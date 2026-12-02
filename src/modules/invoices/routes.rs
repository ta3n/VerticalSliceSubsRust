use axum::Router;
use axum::routing::{get, post};

use super::handlers;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/invoices/{id}", get(handlers::get_invoice))
        .route("/invoices/{id}/pay", post(handlers::pay))
        .route("/invoices/{id}/renewal", get(handlers::renewal_status))
        .route("/invoices/{id}/settle", post(handlers::settle))
        .route("/invoices/{id}/void", post(handlers::void))
        .route(
            "/subscriptions/{id}/invoices",
            get(handlers::list_by_subscription),
        )
}
