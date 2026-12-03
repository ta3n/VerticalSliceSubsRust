//! The cache, correlation ids, fallbacks, health, the API description, migrations and failing infrastructure.

use std::process::Command;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use redis::AsyncCommands;
use sqlx::Connection;
use subscription_management::config::{Env, Settings, parse_postgres};
use subscription_management::infrastructure::migrations;
use uuid::Uuid;

use crate::support::*;

// Port 1 on loopback: nothing listens there, so connects fail immediately.
const UNREACHABLE_POSTGRES: &str =
    "Host=127.0.0.1;Port=1;Database=subscriptions;Username=x;Password=x;Timeout=2";

fn key(id: &str) -> String {
    format!("subs:subscriptions:{id}")
}

async fn redis() -> redis::aio::MultiplexedConnection {
    redis::Client::open(infra().redis_url.as_str())
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .expect("test Redis connection")
}

async fn cached_status(id: &str) -> i64 {
    // Entries are hashes like the .NET RedisCache writes them; the payload is the "data" field.
    let data: Option<String> = redis().await.hget(key(id), "data").await.unwrap();
    let json: serde_json::Value = serde_json::from_str(&data.expect("cached entry")).unwrap();
    json["status"].as_i64().unwrap()
}

// ----- Cache ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn create_warms_the_cache_with_a_bounded_ttl_and_repeat_reads_skip_the_database() {
    let app = TestApp::new().await;
    let id = id(&app
        .create_subscription(
            &NewSubscription {
                name: "Original".into(),
                ..Default::default()
            }
            .json(),
        )
        .await);
    let mut redis = redis().await;
    assert!(redis.exists::<_, bool>(key(&id)).await.unwrap());
    let ttl: i64 = redis.ttl(key(&id)).await.unwrap();
    assert!((250..=300).contains(&ttl), "ttl {ttl}");

    // Change the row behind the API's back: a cache hit still returns the old value.
    sqlx::query("UPDATE subscriptions SET service_name = 'Changed' WHERE id = $1")
        .bind(Uuid::parse_str(&id).unwrap())
        .execute(&mut db().await)
        .await
        .unwrap();
    assert_eq!(
        app.get(&format!("/subscriptions/{id}")).await.json()["serviceName"],
        "Original"
    );

    // After the entry disappears the next read reloads from PostgreSQL and repopulates.
    let _: () = redis.del(key(&id)).await.unwrap();
    assert_eq!(
        app.get(&format!("/subscriptions/{id}")).await.json()["serviceName"],
        "Changed"
    );
    assert!(redis.exists::<_, bool>(key(&id)).await.unwrap());
}

#[tokio::test]
async fn cancel_evicts_so_the_next_read_reloads_the_fresh_status() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    assert!(redis().await.exists::<_, bool>(key(&id)).await.unwrap());
    app.delete(&format!("/subscriptions/{id}")).await;
    assert!(!redis().await.exists::<_, bool>(key(&id)).await.unwrap());
    assert_eq!(app.get(&format!("/subscriptions/{id}")).await.json()["status"], 2);
}

/// A TCP proxy in front of the test Redis that can be cut: `down` refuses connections (cache calls fail at once),
/// `freeze` accepts them but never answers (calls time out, like a paused Redis), `up` lets traffic through again.
/// Every switch drops the connections opened in the previous mode.
struct RedisLink {
    address: String,
    mode: std::sync::Arc<std::sync::atomic::AtomicU8>,
    connections: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
}

const LINK_UP: u8 = 0;
const LINK_DOWN: u8 = 1;
const LINK_FROZEN: u8 = 2;

impl RedisLink {
    async fn start() -> Self {
        use std::sync::atomic::Ordering;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(LINK_UP));
        let connections = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (current, tracked) = (mode.clone(), connections.clone());
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                let pipe = match current.load(Ordering::SeqCst) {
                    LINK_DOWN => continue, // dropped: the connection closes immediately
                    LINK_FROZEN => tokio::spawn(async move {
                        let _held = client; // open, but nothing is ever answered
                        std::future::pending::<()>().await;
                    }),
                    _ => tokio::spawn(async move {
                        if let Ok(mut redis) = tokio::net::TcpStream::connect(&infra().redis).await {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut redis).await;
                        }
                    }),
                };
                tracked.lock().unwrap().push(pipe.abort_handle());
            }
        });
        Self {
            address,
            mode,
            connections,
        }
    }

    fn set(&self, mode: u8) {
        self.mode.store(mode, std::sync::atomic::Ordering::SeqCst);
        for pipe in self.connections.lock().unwrap().drain(..) {
            pipe.abort();
        }
    }

    fn down(&self) {
        self.set(LINK_DOWN);
    }

    fn freeze(&self) {
        self.set(LINK_FROZEN);
    }

    fn up(&self) {
        self.set(LINK_UP);
    }

    async fn app(&self) -> TestApp {
        TestApp::with(Options {
            redis: false,
            env: vec![(
                "ConnectionStrings__Redis",
                format!("{},connectTimeout=300,asyncTimeout=300", self.address),
            )],
            ..Default::default()
        })
        .await
    }
}

async fn is_cached(id: &str) -> bool {
    redis().await.exists(key(id)).await.unwrap()
}

#[tokio::test]
async fn a_cancellation_whose_cache_eviction_fails_is_not_served_stale_once_redis_is_back() {
    let link = RedisLink::start().await;
    let app = link.app().await;
    let id = id(&app.create_subscription(&subscription()).await);
    assert_eq!(cached_status(&id).await, 1);

    link.down();
    assert_eq!(
        app.delete(&format!("/subscriptions/{id}")).await.status,
        StatusCode::NO_CONTENT
    );
    // The eviction failed: the active state is still cached.
    assert_eq!(cached_status(&id).await, 1);

    link.up();
    eventually(Duration::from_secs(10), || async { !is_cached(&id).await }).await;
    assert_eq!(app.get(&format!("/subscriptions/{id}")).await.json()["status"], 2);
}

#[tokio::test]
async fn a_state_change_whose_cache_refresh_fails_is_not_served_stale_once_redis_is_back() {
    let link = RedisLink::start().await;
    let app = link.app().await;
    let id = id(&app.create_subscription(&subscription()).await);

    link.down();
    let paused = app.post(&format!("/subscriptions/{id}/pause")).await;
    assert_eq!(paused.json()["status"], 3);
    // The refresh failed: the active state is still cached.
    assert_eq!(cached_status(&id).await, 1);

    link.up();
    eventually(Duration::from_secs(10), || async { !is_cached(&id).await }).await;
    assert_eq!(app.get(&format!("/subscriptions/{id}")).await.json()["status"], 3);
}

#[tokio::test]
async fn a_frozen_redis_opens_the_circuit_so_requests_stop_waiting_and_it_closes_once_redis_is_back() {
    let link = RedisLink::start().await;
    let app = link.app().await;
    let id = id(&app.create_subscription(&subscription()).await);
    let path = format!("/subscriptions/{id}");

    link.freeze();
    let mut durations = Vec::new();
    for _ in 0..10 {
        let started = Instant::now();
        let response = app.get(&path).await;
        durations.push(started.elapsed());
        // Served from the database while the cache is unavailable.
        assert_eq!(response.json()["status"], 1);
    }
    // The first reads wait for the Redis timeouts; once the circuit is open the rest do not touch Redis.
    assert!(durations[0] >= Duration::from_millis(250), "{durations:?}");
    assert!(
        durations[5..].iter().all(|d| *d < Duration::from_millis(100)),
        "{durations:?}"
    );

    link.up();
    redis().await.del::<_, ()>(key(&id)).await.unwrap();
    // After the open period one read probes Redis, closes the circuit and fills the cache again.
    eventually(Duration::from_secs(15), || async {
        app.get(&path).await;
        is_cached(&id).await
    })
    .await;
}

#[tokio::test]
async fn pause_resume_and_renew_refresh_the_cached_view() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    app.post(&format!("/subscriptions/{id}/pause")).await;
    assert_eq!(cached_status(&id).await, 3);
    app.post(&format!("/subscriptions/{id}/resume")).await;
    assert_eq!(cached_status(&id).await, 1);
    app.post(&format!("/subscriptions/{id}/renew")).await;
    assert_eq!(cached_status(&id).await, 1);
}

#[tokio::test]
async fn a_missing_subscription_is_not_cached_so_a_later_create_is_visible() {
    let app = TestApp::new().await;
    let missing = Uuid::new_v4().to_string();
    assert_eq!(
        app.get(&format!("/subscriptions/{missing}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(!redis().await.exists::<_, bool>(key(&missing)).await.unwrap());
}

#[tokio::test]
async fn without_redis_the_api_falls_back_to_an_in_process_cache_and_still_works() {
    let app = TestApp::with(Options {
        redis: false,
        billing: false,
        ..Default::default()
    })
    .await;
    let id = id(&app.create_subscription(&subscription()).await);
    assert_eq!(
        app.get(&format!("/subscriptions/{id}")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.delete(&format!("/subscriptions/{id}")).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(app.get(&format!("/subscriptions/{id}")).await.json()["status"], 2);
}

#[tokio::test]
async fn an_unreachable_redis_degrades_to_database_reads_instead_of_failing_requests() {
    let app = TestApp::with(Options {
        redis: false,
        billing: false,
        env: vec![(
            "ConnectionStrings__Redis",
            "127.0.0.1:1,abortConnect=false,connectTimeout=200,syncTimeout=200,asyncTimeout=200".into(),
        )],
        ..Default::default()
    })
    .await;
    let id = id(&app.create_subscription(&subscription()).await);
    assert_eq!(
        app.get(&format!("/subscriptions/{id}")).await.status,
        StatusCode::OK
    );
    // Readiness depends on the database only; the aggregate health reports the cache as down.
    assert_eq!(app.get("/health/ready").await.status, StatusCode::OK);
    assert_eq!(app.get("/health").await.status, StatusCode::SERVICE_UNAVAILABLE);
}

// ----- Correlation, fallbacks, health, OpenAPI -----------------------------------------------------------

fn get_with_header(uri: &str, name: &str, value: &str) -> Request<Body> {
    Request::get(uri).header(name, value).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn an_inbound_trace_id_is_echoed_and_appears_in_problems() {
    let app = TestApp::new().await;
    let trace_id = format!("caller-trace-{}", Uuid::new_v4().simple());
    let response = app
        .send(get_with_header(
            &format!("/subscriptions/{}", Uuid::new_v4()),
            "X-Trace-Id",
            &trace_id,
        ))
        .await;
    assert_eq!(response.header("x-trace-id"), Some(trace_id.as_str()));
    let problem = response.problem(StatusCode::NOT_FOUND, "subscription-not-found");
    assert_eq!(problem["traceId"], trace_id.as_str());
}

#[tokio::test]
async fn a_missing_trace_id_is_generated_per_request() {
    let app = TestApp::new().await;
    let a = app.get("/plans").await.header("x-trace-id").unwrap().to_owned();
    let b = app.get("/plans").await.header("x-trace-id").unwrap().to_owned();
    assert!(Uuid::parse_str(&a).is_ok());
    assert_ne!(a, b);
}

#[tokio::test]
async fn unsafe_or_oversized_inbound_trace_ids_are_replaced() {
    let app = TestApp::new().await;
    for value in ["has space", "tab\there", &"a".repeat(500)] {
        let echoed = app.send(get_with_header("/plans", "X-Trace-Id", value)).await;
        let echoed = echoed.header("x-trace-id").unwrap();
        assert_ne!(echoed, value);
        assert!(Uuid::parse_str(echoed).is_ok(), "{echoed}");
    }
}

#[tokio::test]
async fn unknown_routes_and_wrong_methods_are_problems() {
    let app = TestApp::new().await;
    app.get("/nope")
        .await
        .problem_at(StatusCode::NOT_FOUND, "not-found", "/nope");
    app.request(Method::PUT, "/plans")
        .await
        .problem(StatusCode::METHOD_NOT_ALLOWED, "method-not-allowed");
}

#[tokio::test]
async fn health_endpoints_report_up_and_do_not_leak_details() {
    let app = TestApp::new().await;
    for path in ["/health/live", "/health/ready", "/health"] {
        let response = app.get(path).await;
        assert_eq!(response.status, StatusCode::OK, "{path}");
        let body = response.json();
        assert_eq!(body["status"], "UP");
        assert_eq!(body.as_object().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn openapi_document_describes_the_endpoints_when_enabled() {
    let app = TestApp::with(Options {
        env: vec![("OpenApi__Enabled", "true".into())],
        ..Default::default()
    })
    .await;
    let response = app.get("/openapi/v1.json").await;
    assert_eq!(response.status, StatusCode::OK);
    let document = response.json();
    for path in [
        "/subscriptions",
        "/subscriptions/{id}/renew",
        "/plans",
        "/invoices/{id}/pay",
        "/subscriptions/search",
    ] {
        assert!(document["paths"].get(path).is_some(), "{path}");
    }
    assert_eq!(app.get("/scalar").await.status, StatusCode::OK);
}

#[tokio::test]
async fn openapi_is_not_exposed_unless_enabled() {
    let app = TestApp::new().await;
    assert_eq!(app.get("/openapi/v1.json").await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/scalar").await.status, StatusCode::NOT_FOUND);
}

// ----- Telemetry ----------------------------------------------------------------------------------------

#[tokio::test]
async fn health_probes_are_not_traced_but_api_requests_are() {
    let app = TestApp::new().await;
    let traced = |uri: &str| {
        let (traceparent, trace_id) = new_traceparent();
        (
            Request::get(uri)
                .header("traceparent", traceparent)
                .body(Body::empty())
                .unwrap(),
            trace_id,
        )
    };
    let (request, health_trace) = traced("/health/live");
    assert_eq!(app.send(request).await.status, StatusCode::OK);
    let (request, api_trace) = traced("/plans");
    assert_eq!(app.send(request).await.status, StatusCode::OK);

    let span = server_span(&api_trace);
    assert_eq!(span.name, "GET /plans");
    assert_eq!(
        attribute(&span, "http.response.status_code").as_deref(),
        Some("200")
    );
    let health = std::panic::catch_unwind(|| server_span(&health_trace));
    assert!(health.is_err(), "health probes must not be traced");
}

// ----- Failing infrastructure ----------------------------------------------------------------------------

#[tokio::test]
async fn an_unreachable_database_gives_an_opaque_500_and_takes_the_instance_out_of_rotation() {
    let app = TestApp::with(Options {
        redis: false,
        billing: false,
        postgres: Some(UNREACHABLE_POSTGRES.into()),
        ..Default::default()
    })
    .await;
    let problem = app
        .get("/plans")
        .await
        .problem_at(StatusCode::INTERNAL_SERVER_ERROR, "internal", "/plans");
    assert!(
        !problem.to_string().contains("127.0.0.1"),
        "no connection details leak: {problem}"
    );

    let ready = app.get("/health/ready").await;
    assert_eq!(ready.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ready.json()["status"], "DOWN");
    // The process itself is fine: no restart loop.
    assert_eq!(app.get("/health/live").await.status, StatusCode::OK);
}

#[test]
fn a_missing_database_connection_string_fails_at_startup() {
    let error = Settings::from_env(&Env::from_pairs([("ConnectionStrings__Postgres", "")])).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("ConnectionStrings:Postgres is not configured"),
        "{error}"
    );
}

// ----- Migrations ---------------------------------------------------------------------------------------

/// Runs the real migrator binary outside the project directory, so no `.env` file is picked up.
fn run_migrator(args: &[&str], env: Option<&str>) -> i32 {
    let mut command = Command::new(env!("CARGO_BIN_EXE_migrator"));
    command
        .args(args)
        .current_dir(std::env::temp_dir())
        .env_remove("ConnectionStrings__Postgres");
    if let Some(value) = env {
        command.env("ConnectionStrings__Postgres", value);
    }
    command
        .output()
        .expect("migrator runs")
        .status
        .code()
        .expect("exit code")
}

#[tokio::test]
async fn migrator_exit_codes_distinguish_usage_errors_failures_and_success() {
    let _app = TestApp::new().await; // containers up, schema migrated; also serialises with other tests
    let postgres = infra().postgres.clone();
    let codes = tokio::task::spawn_blocking(move || {
        [
            run_migrator(&[], None),                     // no connection string at all
            run_migrator(&[UNREACHABLE_POSTGRES], None), // migration failed
            run_migrator(&[&postgres], None),            // schema up to date
            run_migrator(&[], Some(&postgres)),          // from the environment (compose/Helm)
        ]
    })
    .await
    .unwrap();
    assert_eq!(codes, [2, 1, 0, 0]);
    let options = parse_postgres(&infra().postgres).unwrap().options;
    assert_eq!(migrations::run(&options).await.unwrap(), 0);
}

#[tokio::test]
async fn migrations_are_idempotent_and_detect_tampering() {
    let _app = TestApp::new().await;
    let options = parse_postgres(&infra().postgres).unwrap().options;
    assert_eq!(migrations::run(&options).await.unwrap(), 0);

    execute("UPDATE schema_migrations SET checksum = repeat('0', 64) WHERE version = 2").await;
    let result = migrations::run(&options).await;
    let real = migrations::embedded()
        .into_iter()
        .find(|m| m.version == 2)
        .unwrap()
        .checksum;
    sqlx::query("UPDATE schema_migrations SET checksum = $1 WHERE version = 2")
        .bind(&real)
        .execute(&mut db().await)
        .await
        .unwrap();
    let error = result.expect_err("a modified migration is detected");
    assert!(error.to_string().contains("V2"), "{error}");
    assert_eq!(migrations::run(&options).await.unwrap(), 0);
}

#[tokio::test]
async fn concurrent_migrators_on_a_fresh_database_apply_each_migration_once() {
    let _app = TestApp::new().await;
    let name = format!("fresh_{}", &Uuid::new_v4().simple().to_string()[..8]);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&mut db().await)
        .await
        .unwrap();
    let options = parse_postgres(&infra().postgres).unwrap().options.database(&name);
    let runs = (0..4).map(|_| {
        let options = options.clone();
        tokio::spawn(async move { migrations::run(&options).await.unwrap() })
    });
    let mut applied = 0;
    for run in runs.collect::<Vec<_>>() {
        applied += run.await.unwrap();
    }
    // Every embedded migration applied by exactly one runner.
    assert_eq!(applied, migrations::embedded().len());
    let mut connection = sqlx::PgConnection::connect_with(&options).await.unwrap();
    let journal: i64 = sqlx::query_scalar("SELECT count(*) FROM schema_migrations")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(journal as usize, migrations::embedded().len());
}

#[tokio::test]
async fn the_schema_matches_the_reference_tables() {
    let _app = TestApp::new().await;
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_name = 'subscriptions' ORDER BY ordinal_position",
    )
    .fetch_all(&mut db().await)
    .await
    .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "service_name",
            "price",
            "start_date",
            "trial_ends_at",
            "status",
            "current_period_start",
            "current_period_end"
        ]
    );
}

#[tokio::test]
async fn the_healthcheck_probe_exits_0_for_a_live_instance_and_1_otherwise() {
    let app = TestApp::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app.router.clone()).into_future());

    let probe = |args: Vec<String>| {
        tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            let code = Command::new(env!("CARGO_BIN_EXE_subscription-api"))
                .args(args)
                .current_dir(std::env::temp_dir())
                .output()
                .expect("api binary runs")
                .status
                .code();
            (code, started.elapsed())
        })
    };
    let (live, _) = probe(vec![
        "healthcheck".into(),
        format!("http://{address}/health/live"),
    ])
    .await
    .unwrap();
    let (down, _) = probe(vec!["healthcheck".into(), format!("http://{address}/down")])
        .await
        .unwrap();
    let (closed, elapsed) = probe(vec![
        "healthcheck".into(),
        "http://127.0.0.1:1/health/live".into(),
    ])
    .await
    .unwrap();
    assert_eq!((live, down, closed), (Some(0), Some(1), Some(1)));
    assert!(elapsed < Duration::from_secs(5));
}
