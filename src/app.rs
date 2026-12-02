//! Composition root: builds the shared state from [`Settings`], assembles the router and its middleware, serves.

use std::sync::Arc;

use axum::Router;
use tokio::net::TcpListener;
use tower_http::catch_panic::CatchPanicLayer;

use crate::config::Settings;
use crate::infrastructure::billing::BillingGateway;
use crate::infrastructure::cache::DistributedCache;
use crate::infrastructure::database;
use crate::middleware::{auth, correlation, problem};
use crate::modules::subscriptions::cache::SubscriptionCache;
use crate::modules::{invoices, plans, subscriptions};
use crate::state::AppState;
use crate::{health, openapi};

/// Nothing here connects: the pool, Redis and the Billing channel are lazy, so a dependency that is down
/// surfaces on the requests (and the health checks) that need it, not at startup.
pub fn build_state(settings: &Settings) -> Result<AppState, Box<dyn std::error::Error>> {
    let cache = Arc::new(DistributedCache::new(
        settings.redis.as_ref(),
        settings.cache_ttl,
    )?);
    Ok(AppState {
        db: database::create_pool(&settings.postgres),
        subscription_cache: SubscriptionCache::new(cache.clone()),
        cache,
        billing: Arc::new(BillingGateway::new(settings.billing_address.as_deref())?),
        outbox_enabled: settings.outbox_enabled,
    })
}

/// Outermost first: correlation (trace id, request span), problem rendering, panic → 500, authentication.
pub fn router(state: AppState, settings: &Settings) -> Router {
    let mut routes = Router::new()
        .merge(subscriptions::routes::routes())
        .merge(invoices::routes::routes())
        .merge(plans::routes::routes())
        .merge(health::routes());
    if settings.openapi_enabled {
        routes = routes.merge(openapi::routes());
    }
    let mut app = routes
        .fallback(problem::not_found)
        .method_not_allowed_fallback(problem::method_not_allowed)
        .with_state(state);
    if let Some(auth_settings) = &settings.auth {
        let authenticator = Arc::new(auth::Authenticator::new(auth_settings, settings.openapi_enabled));
        app = app.layer(axum::middleware::from_fn_with_state(
            authenticator,
            auth::middleware,
        ));
    }
    app.layer(CatchPanicLayer::custom(problem::panic_response))
        .layer(axum::middleware::from_fn(problem::middleware))
        .layer(axum::middleware::from_fn(correlation::middleware))
}

/// Serves until SIGTERM or Ctrl-C, then lets in-flight requests finish.
pub async fn serve(listener: TcpListener, app: Router) -> std::io::Result<()> {
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("Shutting down");
}
