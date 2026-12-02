use axum::Router;
use axum::routing::{get, post};

use super::handlers;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/subscriptions", post(handlers::create))
        .route("/subscriptions/search", post(handlers::search))
        .route(
            "/subscriptions/{id}",
            get(handlers::get_subscription).delete(handlers::cancel),
        )
        .route("/subscriptions/{id}/pause", post(handlers::pause))
        .route("/subscriptions/{id}/resume", post(handlers::resume))
        .route("/subscriptions/{id}/renew", post(handlers::renew))
        .route("/subscriptions/{id}/renewals", post(handlers::start_renewal))
}
