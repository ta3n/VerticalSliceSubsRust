//! Shared test harness. One real PostgreSQL and Redis (Testcontainers) serve the whole run; the schema is
//! created by the real migrator. Each test builds the app in-process from configuration (like
//! `WebApplicationFactory`) and drives it with `oneshot`. Tests run one at a time (they share the database
//! and some truncate tables), and each gets its own stand-in Billing gRPC server.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use chrono::NaiveDateTime;
use http_body_util::BodyExt;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, Row};
use subscription_management::billing_proto::billing_service_server::{BillingService, BillingServiceServer};
use subscription_management::billing_proto::{
    GetRenewalRequest, RenewalQuoteReply, RenewalQuoteRequest, RenewalReply,
};
use subscription_management::config::{Env, Settings, parse_postgres};
use subscription_management::infrastructure::migrations;
use subscription_management::{app, state::AppState, telemetry};
use testcontainers::runners::SyncRunner;
use testcontainers::{Container, ImageExt};
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::redis::Redis;
use tonic::{Request as GrpcRequest, Response as GrpcResponse, Status};
use tower::ServiceExt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

// ---------------------------------------------------------------------------------------------------------
// Containers

pub struct Infra {
    /// Npgsql format, as deployments configure it.
    pub postgres: String,
    /// StackExchange.Redis format.
    pub redis: String,
    pub redis_url: String,
}

type Containers = (Container<Postgres>, Container<Redis>);
static CONTAINERS: Mutex<Option<Containers>> = Mutex::new(None);

pub fn infra() -> &'static Infra {
    static INFRA: OnceLock<Infra> = OnceLock::new();
    // The sync runner owns a Tokio runtime, which cannot start inside a test's runtime: use a plain thread.
    INFRA.get_or_init(|| {
        std::thread::spawn(start_containers)
            .join()
            .expect("starting the test containers")
    })
}

fn start_containers() -> Infra {
    let postgres = Postgres::default()
        .with_tag("17-alpine")
        .start()
        .expect("PostgreSQL container");
    let redis = Redis::default()
        .with_tag("7-alpine")
        .start()
        .expect("Redis container");
    let pg_port = postgres.get_host_port_ipv4(5432).expect("PostgreSQL port");
    let redis_port = redis.get_host_port_ipv4(6379).expect("Redis port");
    let infra = Infra {
        postgres: format!(
            "Host=127.0.0.1;Port={pg_port};Database=postgres;Username=postgres;Password=postgres;Maximum Pool Size=20"
        ),
        redis: format!("127.0.0.1:{redis_port}"),
        redis_url: format!("redis://127.0.0.1:{redis_port}"),
    };
    let options = parse_postgres(&infra.postgres)
        .expect("test connection string")
        .options;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(migrations::run(&options))
        .expect("migrations");

    *CONTAINERS.lock().expect("containers") = Some((postgres, redis));
    // Statics are never dropped: remove the containers when the test process exits.
    // SAFETY: registers a plain `extern "C"` function that only takes and drops the containers.
    unsafe { libc::atexit(remove_containers) };
    infra
}

extern "C" fn remove_containers() {
    if let Ok(mut containers) = CONTAINERS.lock() {
        drop(containers.take());
    }
}

pub async fn db() -> PgConnection {
    let options = parse_postgres(&infra().postgres)
        .expect("test connection string")
        .options;
    PgConnection::connect_with(&options)
        .await
        .expect("test database connection")
}

pub async fn execute(sql: &'static str) {
    sqlx::raw_sql(sql).execute(&mut db().await).await.expect(sql);
}

#[derive(Debug)]
pub struct OutboxRow {
    pub kind: String,
    pub payload: Value,
    pub traceparent: Option<String>,
    pub occurred_at: NaiveDateTime,
}

/// The outbox messages about one subscription, oldest first (the table is shared by every test).
pub async fn outbox_for(subscription_id: &str) -> Vec<OutboxRow> {
    let rows = sqlx::query(
        "SELECT type, payload, traceparent, occurred_at FROM outbox_messages \
         WHERE payload::jsonb ->> 'subscriptionId' = $1 ORDER BY id",
    )
    .bind(subscription_id)
    .fetch_all(&mut db().await)
    .await
    .expect("outbox query");
    rows.iter()
        .map(|r| OutboxRow {
            kind: r.get("type"),
            payload: serde_json::from_str(r.get::<&str, _>("payload")).expect("outbox payload is JSON"),
            traceparent: r.get("traceparent"),
            occurred_at: r.get("occurred_at"),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------
// Tracing: request spans become OpenTelemetry spans kept in memory, so tests can inspect them.

fn spans_exporter() -> &'static InMemorySpanExporter {
    static EXPORTER: OnceLock<(InMemorySpanExporter, SdkTracerProvider)> = OnceLock::new();
    &EXPORTER
        .get_or_init(|| {
            let exporter = InMemorySpanExporter::default();
            let provider = SdkTracerProvider::builder()
                .with_simple_exporter(exporter.clone())
                .build();
            let _ = tracing_subscriber::registry()
                .with(telemetry::tracing_layer(&provider))
                .try_init();
            (exporter, provider)
        })
        .0
}

/// The finished server span of the trace `trace_id` (32 hex digits).
pub fn server_span(trace_id: &str) -> SpanData {
    spans_exporter()
        .get_finished_spans()
        .expect("finished spans")
        .into_iter()
        .find(|s| s.span_context.trace_id().to_string() == trace_id && s.name.contains(' '))
        .unwrap_or_else(|| panic!("no server span for trace {trace_id}"))
}

pub fn attribute(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.to_string())
}

/// A fresh W3C `traceparent` and its trace id.
pub fn new_traceparent() -> (String, String) {
    let trace_id = uuid::Uuid::new_v4().simple().to_string();
    let span_id = &uuid::Uuid::new_v4().simple().to_string()[..16];
    (format!("00-{trace_id}-{span_id}-01"), trace_id)
}

// ---------------------------------------------------------------------------------------------------------
// The app under test

pub struct Options {
    /// The Redis container (otherwise the in-process cache).
    pub redis: bool,
    /// Overrides the PostgreSQL connection string (e.g. an unreachable server).
    pub postgres: Option<String>,
    /// A stand-in Billing service with the outbox on, as the AppHost runs it. Without it both stay as shipped.
    pub billing: bool,
    pub env: Vec<(&'static str, String)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            redis: true,
            postgres: None,
            billing: true,
            env: Vec::new(),
        }
    }
}

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
    pub billing: FakeBilling,
    _serial: Option<tokio::sync::MutexGuard<'static, ()>>,
}

impl TestApp {
    pub async fn new() -> Self {
        Self::with(Options::default()).await
    }

    pub async fn with(options: Options) -> Self {
        let serial = SERIAL.lock().await;
        let mut app = Self::alongside(options).await;
        app._serial = Some(serial);
        app
    }

    /// A second app in the same test, e.g. with other settings (the first one holds the serial lock).
    pub async fn alongside(options: Options) -> Self {
        let infra = infra();
        spans_exporter();
        let billing = FakeBilling::default();

        let mut env = Env::from_pairs([(
            "ConnectionStrings__Postgres",
            options.postgres.clone().unwrap_or_else(|| infra.postgres.clone()),
        )]);
        if options.redis {
            env.set("ConnectionStrings__Redis", infra.redis.clone());
        }
        if options.billing {
            env.set("Outbox__Enabled", "true");
            env.set("Billing__GrpcAddress", billing.serve().await);
        }
        for (key, value) in options.env {
            env.set(key, value);
        }
        let settings = Settings::from_env(&env).expect("test settings");
        let state = app::build_state(&settings).expect("test state");
        let router = app::router(state.clone(), &settings);
        Self {
            router,
            state,
            billing,
            _serial: None,
        }
    }

    pub async fn send(&self, request: Request<Body>) -> TestResponse {
        let response = self.router.clone().oneshot(request).await.expect("infallible");
        let (parts, body) = response.into_parts();
        let body = body.collect().await.expect("response body").to_bytes();
        TestResponse {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }

    pub async fn request(&self, method: Method, uri: &str) -> TestResponse {
        self.send(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    pub async fn get(&self, uri: &str) -> TestResponse {
        self.request(Method::GET, uri).await
    }

    pub async fn delete(&self, uri: &str) -> TestResponse {
        self.request(Method::DELETE, uri).await
    }

    /// POST without a body.
    pub async fn post(&self, uri: &str) -> TestResponse {
        self.request(Method::POST, uri).await
    }

    pub async fn post_json(&self, uri: &str, body: &Value) -> TestResponse {
        self.post_raw(uri, "application/json", &body.to_string()).await
    }

    pub async fn post_raw(&self, uri: &str, content_type: &str, body: &str) -> TestResponse {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body.to_owned()))
            .unwrap();
        self.send(request).await
    }

    /// Sends the requests concurrently; the responses come back in the order of the requests.
    pub async fn all(&self, requests: Vec<Request<Body>>) -> Vec<TestResponse> {
        let mut tasks = Vec::new();
        for request in requests {
            let router = self.router.clone();
            tasks.push(tokio::spawn(async move {
                let response = router.oneshot(request).await.expect("infallible");
                let (parts, body) = response.into_parts();
                let body = body.collect().await.expect("response body").to_bytes();
                TestResponse {
                    status: parts.status,
                    headers: parts.headers,
                    body,
                }
            }));
        }
        let mut responses = Vec::new();
        for task in tasks {
            responses.push(task.await.expect("request task"));
        }
        responses
    }

    /// Runs `count` copies of a request concurrently and returns their statuses.
    pub async fn concurrently(&self, count: usize, method: Method, uri: &str) -> Vec<StatusCode> {
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..count {
            let router = self.router.clone();
            let request = Request::builder()
                .method(method.clone())
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            tasks.spawn(async move { router.oneshot(request).await.expect("infallible").status() });
        }
        tasks.join_all().await
    }

    pub async fn create_subscription(&self, body: &Value) -> Value {
        let response = self.post_json("/subscriptions", body).await;
        assert_eq!(response.status, StatusCode::CREATED, "{}", response.text());
        response.json()
    }

    /// Creates a subscription and renews it once: (subscription id, invoice).
    pub async fn renewed_subscription(&self, body: &Value) -> (String, Value) {
        let id = id(&self.create_subscription(body).await);
        let response = self.post(&format!("/subscriptions/{id}/renew")).await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        (id, response.json()["invoice"].clone())
    }
}

pub struct TestResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl TestResponse {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.text()))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// Asserts an RFC 9457 response with the common members and returns the body.
    #[track_caller]
    pub fn problem(&self, status: StatusCode, slug: &str) -> Value {
        assert_eq!(self.status, status, "{}", self.text());
        assert_eq!(self.header("content-type"), Some("application/problem+json"));
        let body = self.json();
        assert_eq!(body["type"], format!("https://api.demo/errors/{slug}"), "{body}");
        assert_eq!(body["status"], status.as_u16(), "{body}");
        assert!(body["title"].as_str().is_some_and(|t| !t.is_empty()), "{body}");
        assert!(body["traceId"].as_str().is_some_and(|t| !t.is_empty()), "{body}");
        assert!(body.get("timestamp").is_some(), "{body}");
        body
    }

    #[track_caller]
    pub fn problem_at(&self, status: StatusCode, slug: &str, path: &str) -> Value {
        let body = self.problem(status, slug);
        assert_eq!(body["instance"], path, "{body}");
        body
    }
}

pub fn json_request(method: Method, uri: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

pub fn empty_request(method: Method, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

// ---------------------------------------------------------------------------------------------------------
// Request bodies and JSON helpers

/// A JSON number written exactly as given (serde_json keeps arbitrary precision).
pub fn number(text: &str) -> Value {
    serde_json::from_str(text).expect("a JSON number")
}

/// A decimal JSON member, compared by value (`12.50` equals `12.5`).
#[track_caller]
pub fn dec(value: &Value) -> Decimal {
    value
        .to_string()
        .parse()
        .unwrap_or_else(|_| panic!("not a decimal: {value}"))
}

#[track_caller]
pub fn d(text: &str) -> Decimal {
    text.parse().expect("decimal literal")
}

#[track_caller]
pub fn id(value: &Value) -> String {
    value["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no id: {value}"))
        .to_owned()
}

pub fn ids(page: &Value) -> Vec<String> {
    page["items"].as_array().expect("items").iter().map(id).collect()
}

pub struct NewSubscription {
    pub name: String,
    pub price: &'static str,
    pub start: &'static str,
    pub trial: Option<&'static str>,
}

impl Default for NewSubscription {
    fn default() -> Self {
        Self {
            name: "Netflix".into(),
            price: "99000",
            start: "2026-09-05",
            trial: None,
        }
    }
}

impl NewSubscription {
    pub fn json(&self) -> Value {
        json!({ "serviceName": self.name, "price": number(self.price), "startDate": self.start, "trialEndsAt": self.trial })
    }
}

pub fn subscription() -> Value {
    NewSubscription::default().json()
}

// ---------------------------------------------------------------------------------------------------------
// Stand-in Billing service

#[derive(Debug, Clone, PartialEq)]
pub struct QuoteCall {
    pub subscription_id: String,
    pub price: Decimal,
    pub currency: String,
    pub period_start: String,
    pub period_end: String,
}

pub type QuoteFn = Arc<dyn Fn(&QuoteCall) -> Result<RenewalQuoteReply, Status> + Send + Sync>;

pub struct FakeState {
    pub quote_calls: Vec<QuoteCall>,
    pub quote: QuoteFn,
    pub renewal_calls: usize,
    pub renewals: HashMap<String, RenewalReply>,
    /// Makes GetRenewal fail with this status instead.
    pub renewal_error: Option<Status>,
    /// GetRenewalQuote never answers (until the client gives up).
    pub hang: bool,
}

/// Programmable Billing over real gRPC: records every quote request, quotes price plus 10 % tax unless
/// `quote` is replaced, and answers renewal lookups from `renewals`.
#[derive(Clone)]
pub struct FakeBilling(pub Arc<Mutex<FakeState>>);

pub fn price_plus_ten_percent() -> QuoteFn {
    Arc::new(|call: &QuoteCall| {
        let tax = call.price * d("0.10");
        Ok(RenewalQuoteReply {
            net: call.price.to_string(),
            tax: tax.to_string(),
            total: (call.price + tax).to_string(),
            tax_rate: "0.10".into(),
        })
    })
}

impl Default for FakeBilling {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(FakeState {
            quote_calls: Vec::new(),
            quote: price_plus_ten_percent(),
            renewal_calls: 0,
            renewals: HashMap::new(),
            renewal_error: None,
            hang: false,
        })))
    }
}

impl FakeBilling {
    pub fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().expect("fake billing state")
    }

    pub fn set_quote(
        &self,
        quote: impl Fn(&QuoteCall) -> Result<RenewalQuoteReply, Status> + Send + Sync + 'static,
    ) {
        self.state().quote = Arc::new(quote);
    }

    pub fn quote_calls(&self) -> Vec<QuoteCall> {
        self.state().quote_calls.clone()
    }

    /// Serves on a free local port (for the current test's runtime) and returns the address.
    pub async fn serve(&self) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("free port");
        let address = listener.local_addr().expect("local address");
        let server = tonic::transport::Server::builder()
            .add_service(BillingServiceServer::new(self.clone()))
            .serve_with_incoming(tonic::transport::server::TcpIncoming::from(listener));
        tokio::spawn(server);
        format!("http://{address}")
    }
}

#[tonic::async_trait]
impl BillingService for FakeBilling {
    async fn get_renewal_quote(
        &self,
        request: GrpcRequest<RenewalQuoteRequest>,
    ) -> Result<GrpcResponse<RenewalQuoteReply>, Status> {
        let r = request.into_inner();
        let call = QuoteCall {
            subscription_id: r.subscription_id,
            price: r.price.parse().map_err(|_| Status::invalid_argument("price"))?,
            currency: r.currency,
            period_start: r.period_start,
            period_end: r.period_end,
        };
        let (quote, hang) = {
            let mut state = self.state();
            state.quote_calls.push(call.clone());
            (state.quote.clone(), state.hang)
        };
        if hang {
            std::future::pending::<()>().await;
        }
        quote(&call).map(GrpcResponse::new)
    }

    async fn get_renewal(
        &self,
        request: GrpcRequest<GetRenewalRequest>,
    ) -> Result<GrpcResponse<RenewalReply>, Status> {
        let invoice_id = request.into_inner().invoice_id;
        let mut state = self.state();
        state.renewal_calls += 1;
        if let Some(status) = &state.renewal_error {
            return Err(status.clone());
        }
        state
            .renewals
            .get(&invoice_id)
            .cloned()
            .map(GrpcResponse::new)
            .ok_or_else(|| Status::not_found(format!("No renewal for invoice {invoice_id}")))
    }
}

/// Polls `condition` until it holds (or fails the test after `timeout`).
pub async fn eventually<F, Fut>(timeout: Duration, mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    while !condition().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not met within {timeout:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
