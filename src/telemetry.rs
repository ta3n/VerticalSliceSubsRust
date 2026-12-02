//! Structured JSON logs to stdout and, when `OTEL_EXPORTER_OTLP_ENDPOINT` is set, OpenTelemetry traces over
//! OTLP/gRPC (the exporter reads the standard `OTEL_*` variables itself). W3C trace context is continued from
//! incoming requests, injected into gRPC calls and stored with outbox rows.

use axum::http::HeaderMap;
use opentelemetry::propagation::{Extractor, Injector};
use opentelemetry::trace::{TraceContextExt, TracerProvider as _};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

use crate::config::Env;

pub const DEFAULT_SERVICE_NAME: &str = "subscription-management";

/// Flushes pending spans on drop.
pub struct TelemetryGuard(Option<SdkTracerProvider>);

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        if let Some(provider) = self.0.take()
            && let Err(e) = provider.shutdown()
        {
            eprintln!("OpenTelemetry shutdown failed: {e}");
        }
    }
}

/// `RUST_LOG`, else `Logging__LogLevel__Default` (.NET level names), else `info`.
pub fn log_filter(env: &Env) -> String {
    if let Some(filter) = env.get("RUST_LOG") {
        return filter.to_owned();
    }
    let level = match env
        .get("Logging__LogLevel__Default")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("trace") => "trace",
        Some("debug") => "debug",
        Some("warning") => "warn",
        Some("error") | Some("critical") => "error",
        Some("none") => "off",
        _ => "info",
    };
    // Framework and driver chatter stays at warn, like "Microsoft.AspNetCore": "Warning" in the source.
    format!("{level},sqlx=warn,h2=warn,hyper=warn,hyper_util=warn,tower=warn,tonic=warn,reqwest=warn")
}

/// Request spans always carry a W3C trace context (continued from `traceparent` or started here), so outbox
/// rows and Billing calls propagate it like the .NET Activity does. Spans leave the process only when
/// `OTEL_EXPORTER_OTLP_ENDPOINT` is set. The log level applies to the JSON logs only, not to tracing.
pub fn init(env: &Env) -> TelemetryGuard {
    let filter = EnvFilter::try_new(log_filter(env)).unwrap_or_else(|_| EnvFilter::new("info"));
    let logs = tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_target(true)
        .with_filter(filter);

    let provider = tracer_provider(env);
    let _ = tracing_subscriber::registry()
        .with(logs)
        .with(tracing_layer(&provider))
        .try_init();
    TelemetryGuard(Some(provider))
}

/// Bridges `tracing` spans (INFO and above) to OpenTelemetry and installs the W3C propagator.
pub fn tracing_layer<S>(provider: &SdkTracerProvider) -> impl Layer<S> + use<S>
where
    S: tracing::Subscriber + for<'span> tracing_subscriber::registry::LookupSpan<'span>,
{
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    tracing_opentelemetry::layer()
        .with_tracer(provider.tracer(DEFAULT_SERVICE_NAME))
        .with_filter(tracing_subscriber::filter::LevelFilter::INFO)
}

fn tracer_provider(env: &Env) -> SdkTracerProvider {
    let service_name = env
        .get("OTEL_SERVICE_NAME")
        .unwrap_or(DEFAULT_SERVICE_NAME)
        .to_owned();
    let builder = SdkTracerProvider::builder().with_resource(
        opentelemetry_sdk::Resource::builder()
            .with_service_name(service_name)
            .build(),
    );
    if env.get("OTEL_EXPORTER_OTLP_ENDPOINT").is_none() {
        return builder.build();
    }
    // The exporter reads the standard OTEL_EXPORTER_OTLP_* variables itself.
    match opentelemetry_otlp::SpanExporter::builder().with_tonic().build() {
        Ok(exporter) => builder.with_batch_exporter(exporter).build(),
        Err(e) => {
            eprintln!("OpenTelemetry exporter disabled: {e}");
            builder.build()
        }
    }
}

/// Continues the caller's trace (`traceparent` header) in `span`.
pub fn set_parent_from_headers(span: &tracing::Span, headers: &HeaderMap) {
    let context = opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&HeaderExtractor(headers))
    });
    if context.span().span_context().is_valid() {
        let _ = span.set_parent(context);
    }
}

/// The W3C `traceparent` of the current span, when tracing is exported.
pub fn current_traceparent() -> Option<String> {
    let context = tracing::Span::current().context();
    let span = context.span();
    let sc = span.span_context();
    sc.is_valid().then(|| {
        format!(
            "00-{}-{}-{:02x}",
            sc.trace_id(),
            sc.span_id(),
            sc.trace_flags().to_u8()
        )
    })
}

/// Adds the current trace context to outgoing gRPC metadata.
pub fn inject_into(metadata: &mut tonic::metadata::MetadataMap) {
    let context = tracing::Span::current().context();
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&context, &mut MetadataInjector(metadata))
    });
}

/// Tags the request span (and its trace) with the invoice the request is about.
pub fn record_invoice(id: uuid::Uuid) {
    tracing::Span::current().record("invoice.id", tracing::field::display(id));
}

/// Tags the request span (and its trace) with the subscription the request is about.
pub fn record_subscription(id: uuid::Uuid) {
    tracing::Span::current().record("subscription.id", tracing::field::display(id));
}

struct HeaderExtractor<'a>(&'a HeaderMap);

impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|k| k.as_str()).collect()
    }
}

struct MetadataInjector<'a>(&'a mut tonic::metadata::MetadataMap);

impl Injector for MetadataInjector<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(key), Ok(value)) = (
            tonic::metadata::MetadataKey::from_bytes(key.as_bytes()),
            tonic::metadata::MetadataValue::try_from(value.as_str()),
        ) {
            self.0.insert(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotnet_log_levels_are_mapped() {
        let filter = |pairs: &[(&str, &str)]| log_filter(&Env::from_pairs(pairs.iter().copied()));
        assert!(filter(&[]).starts_with("info,"));
        assert!(filter(&[("Logging__LogLevel__Default", "Warning")]).starts_with("warn,"));
        assert_eq!(
            filter(&[("RUST_LOG", "debug"), ("Logging__LogLevel__Default", "Error")]),
            "debug"
        );
    }

    #[test]
    fn outside_a_request_span_there_is_no_traceparent() {
        assert_eq!(current_traceparent(), None);
    }
}
