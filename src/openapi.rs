//! The API description (`/openapi/v1.json`) and the Scalar reference UI (`/scalar`); mapped only when
//! `OpenApi:Enabled` is true.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::Router;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};
use utoipa_scalar::{Scalar, Servable};

use crate::modules::{invoices, plans, subscriptions};
use crate::state::AppState;

/// An RFC 9457 problem as this API writes it (`application/problem+json`).
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct ProblemDocument {
    /// `https://api.demo/errors/{slug}`
    #[serde(rename = "type")]
    kind: String,
    title: String,
    status: u16,
    detail: Option<String>,
    instance: String,
    timestamp: String,
    trace_id: String,
    /// Field name → messages, for `validation-failed`.
    errors: Option<BTreeMap<String, Vec<String>>>,
}

#[derive(OpenApi)]
#[openapi(
    info(title = "SubscriptionManagement.Api | v1", version = "1.0.0"),
    paths(
        subscriptions::handlers::create,
        subscriptions::handlers::get_subscription,
        subscriptions::handlers::cancel,
        subscriptions::handlers::pause,
        subscriptions::handlers::resume,
        subscriptions::handlers::renew,
        subscriptions::handlers::start_renewal,
        subscriptions::handlers::search,
        invoices::handlers::list_by_subscription,
        invoices::handlers::get_invoice,
        invoices::handlers::pay,
        invoices::handlers::renewal_status,
        invoices::handlers::settle,
        invoices::handlers::void,
        plans::handlers::create,
        plans::handlers::get_plan,
        plans::handlers::list,
    )
)]
pub struct ApiDoc;

static DOCUMENT: LazyLock<String> = LazyLock::new(|| {
    ApiDoc::openapi()
        .to_json()
        .expect("the OpenAPI document serialises")
});

async fn document() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "application/json;charset=utf-8")],
        DOCUMENT.as_str(),
    )
        .into_response()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/openapi/v1.json", get(document))
        .merge(Scalar::with_url("/scalar", ApiDoc::openapi()))
}
