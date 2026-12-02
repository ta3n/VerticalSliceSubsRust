//! `/health/live`: the process is up. `/health/ready`: the database answers (Redis is optional and must not take
//! the instance out of rotation). `/health`: every component. Each answers `{"status":"UP"|"DOWN"}`, 200 or 503.
//!
//! [`probe`] is the `healthcheck [url]` mode used as the container HEALTHCHECK (the distroless image has no curl).

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::any;

use crate::config::{Env, listen_address};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/health/live", any(live))
        .route("/health/ready", any(ready))
        .route("/health", any(all))
}

async fn live() -> Response {
    report(true)
}

async fn ready(State(state): State<AppState>) -> Response {
    report(database_ok(&state).await)
}

async fn all(State(state): State<AppState>) -> Response {
    let (database, cache) = tokio::join!(database_ok(&state), cache_ok(&state));
    report(database && cache)
}

async fn database_ok(state: &AppState) -> bool {
    match sqlx::query("SELECT 1").execute(&state.db).await {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(error = %e, "Health check: database unreachable");
            false
        }
    }
}

async fn cache_ok(state: &AppState) -> bool {
    match state.cache.get("health-probe").await {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(error = %e, "Health check: cache unreachable");
            false
        }
    }
}

fn report(healthy: bool) -> Response {
    let (status, body) = if healthy {
        (StatusCode::OK, r#"{"status":"UP"}"#)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"DOWN"}"#)
    };
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// GETs `url` (default: this instance's `/health/live`) and returns the exit code: 0 on a 2xx, else 1.
pub async fn probe(url: Option<&str>, env: &Env) -> u8 {
    let url = match url {
        Some(url) => url.to_owned(),
        None => {
            let port = listen_address(env).map_or(8080, |a| a.port());
            format!("http://127.0.0.1:{port}/health/live")
        }
    };
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(3)).build() else {
        return 1;
    };
    match client.get(&url).send().await {
        Ok(response) if response.status().is_success() => 0,
        _ => 1,
    }
}
