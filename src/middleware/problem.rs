//! Writes the `application/problem+json` body of every response that carries a [`Problem`] (handler errors,
//! extractor rejections, 404/405 fallbacks, authentication failures, panics), adding the members only the
//! request knows: `instance` (the path), `timestamp` and `traceId`.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::correlation::TraceId;
use crate::error::Problem;
use crate::shared::time::format_utc;

pub async fn middleware(request: Request, next: Next) -> Response {
    let instance = request.uri().path().to_owned();
    let trace_id = request.extensions().get::<TraceId>().map(|t| t.0.clone());
    let mut response = next.run(request).await;
    let Some(problem) = response.extensions_mut().remove::<Problem>() else {
        return response;
    };

    let timestamp = format_utc(&chrono::Utc::now());
    let body = problem.body(&instance, &timestamp, trace_id.as_deref().unwrap_or_default());
    let bytes = serde_json::to_vec(&body).expect("a problem always serialises");
    let (mut parts, _) = response.into_parts();
    parts.status = problem.status;
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    Response::from_parts(parts, Body::from(bytes))
}

pub async fn not_found() -> Response {
    Problem::for_status(StatusCode::NOT_FOUND).into_response()
}

pub async fn method_not_allowed() -> Response {
    Problem::for_status(StatusCode::METHOD_NOT_ALLOWED).into_response()
}

/// A panicking handler is a bug: log it and answer with the opaque 500 problem.
pub fn panic_response(panic: Box<dyn std::any::Any + Send + 'static>) -> Response {
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("non-string panic payload");
    tracing::error!(panic = message, "Handler panicked");
    Problem::internal().into_response()
}
