use axum::Router;
use axum::routing::get;

use super::handlers;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/plans", get(handlers::list).post(handlers::create))
        .route("/plans/{code}", get(handlers::get_plan))
}
