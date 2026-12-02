//! Correlation: honours an inbound `X-Trace-Id` when it is a short printable token, otherwise generates one;
//! echoes it on the response, exposes it to the problem renderer and logs it on the request span (which also
//! continues the caller's W3C trace). Health probes are not traced.

use std::sync::Arc;

use axum::extract::{MatchedPath, Request};
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;
use tracing::field::Empty;
use uuid::Uuid;

use crate::telemetry;

pub const HEADER: &str = "x-trace-id";
const MAX_LENGTH: usize = 128;

#[derive(Debug, Clone)]
pub struct TraceId(pub Arc<str>);

/// Rejecting control characters, spaces and oversize values prevents header and log injection.
pub fn is_acceptable(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_LENGTH && value.bytes().all(|b| b > b' ' && b < 0x7f)
}

pub async fn middleware(mut request: Request, next: Next) -> Response {
    let trace_id: Arc<str> = request
        .headers()
        .get(HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|v| is_acceptable(v))
        .map(Arc::from)
        .unwrap_or_else(|| Arc::from(Uuid::new_v4().to_string()));
    request.extensions_mut().insert(TraceId(trace_id.clone()));

    let path = request.uri().path();
    let span = if path.starts_with("/health") {
        tracing::Span::none()
    } else {
        let method = request.method().as_str();
        let route = request
            .extensions()
            .get::<MatchedPath>()
            .map_or(path, |m| m.as_str());
        let span = tracing::info_span!(
            "request",
            otel.name = %format!("{method} {route}"),
            otel.kind = "server",
            http.request.method = %method,
            http.route = %route,
            url.path = %path,
            trace_id = %trace_id,
            correlation.id = %trace_id,
            http.response.status_code = Empty,
            otel.status_code = Empty,
            invoice.id = Empty,
            subscription.id = Empty,
        );
        telemetry::set_parent_from_headers(&span, request.headers());
        span
    };

    let mut response = next.run(request).instrument(span.clone()).await;
    let status = response.status();
    span.record("http.response.status_code", status.as_u16());
    if status.is_server_error() {
        span.record("otel.status_code", "ERROR");
    }
    if let Ok(value) = HeaderValue::from_str(&trace_id) {
        response.headers_mut().insert(HEADER, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_printable_tokens_are_accepted() {
        assert!(is_acceptable("caller-trace-1"));
        assert!(!is_acceptable(""));
        assert!(!is_acceptable("has space"));
        assert!(!is_acceptable("tab\there"));
        assert!(!is_acceptable(&"a".repeat(129)));
        assert!(is_acceptable(&"a".repeat(128)));
    }
}
