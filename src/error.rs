//! Failures and their RFC 9457 problem representation.
//!
//! A handler returns `Err(AppError)`. `IntoResponse` turns it into a bodiless response that carries the
//! [`Problem`] as an extension; the problem middleware (which knows the request path and trace id) writes the
//! `application/problem+json` body. Unexpected failures are logged here and rendered as an opaque 500.

use std::borrow::Cow;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::ser::{Serialize, SerializeMap, Serializer};

pub const TYPE_BASE: &str = "https://api.demo/errors/";

/// Standard members a problem extension must not redefine (RFC 9457 §3.2).
const RESERVED: [&str; 8] = [
    "type",
    "title",
    "status",
    "detail",
    "instance",
    "timestamp",
    "traceId",
    "errors",
];

#[derive(Debug, Clone, PartialEq)]
pub enum ExtensionValue {
    Str(String),
    Int(i64),
    Bool(bool),
}

impl From<String> for ExtensionValue {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}

impl From<&str> for ExtensionValue {
    fn from(v: &str) -> Self {
        Self::Str(v.to_owned())
    }
}

impl From<uuid::Uuid> for ExtensionValue {
    fn from(v: uuid::Uuid) -> Self {
        Self::Str(v.to_string())
    }
}

impl Serialize for ExtensionValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Str(v) => s.serialize_str(v),
            Self::Int(v) => s.serialize_i64(*v),
            Self::Bool(v) => s.serialize_bool(*v),
        }
    }
}

/// Field name → messages, in the order the fields were reported.
pub type FieldErrors = Vec<(String, Vec<String>)>;

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub status: StatusCode,
    pub slug: Cow<'static, str>,
    pub title: Cow<'static, str>,
    pub detail: Option<String>,
    pub extensions: Vec<(&'static str, ExtensionValue)>,
    pub errors: Option<FieldErrors>,
}

impl Problem {
    pub fn new(
        status: StatusCode,
        slug: &'static str,
        title: &'static str,
        detail: impl Into<Option<String>>,
    ) -> Self {
        Self {
            status,
            slug: Cow::Borrowed(slug),
            title: Cow::Borrowed(title),
            detail: detail.into(),
            extensions: Vec::new(),
            errors: None,
        }
    }

    pub fn with(mut self, key: &'static str, value: impl Into<ExtensionValue>) -> Self {
        assert!(
            !RESERVED.contains(&key),
            "problem extension '{key}' collides with a standard member"
        );
        self.extensions.push((key, value.into()));
        self
    }

    pub fn validation(errors: FieldErrors) -> Self {
        let title = "One or more validation errors occurred.";
        let mut problem = Self::new(StatusCode::BAD_REQUEST, "validation", title, title.to_owned());
        problem.errors = Some(errors);
        problem
    }

    pub fn malformed_request() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "malformed-request",
            "The request could not be understood.",
            "The request body or parameters are malformed.".to_owned(),
        )
    }

    pub fn value_out_of_range() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "value-out-of-range",
            "A numeric value is out of range.",
            "A numeric value exceeds the supported range.".to_owned(),
        )
    }

    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "An unexpected error occurred.",
            None,
        )
    }

    /// The generic problem for a bare status code (the source's `UseStatusCodePages`).
    pub fn for_status(status: StatusCode) -> Self {
        let (slug, title) = match status.as_u16() {
            404 => ("not-found", "Resource not found"),
            405 => ("method-not-allowed", "Method not allowed"),
            415 => ("unsupported-media-type", "Unsupported media type"),
            _ => ("http-error", "The request failed"),
        };
        Self::new(status, slug, title, None)
    }

    /// The JSON body, with the members every problem shares.
    pub fn body<'a>(&'a self, instance: &'a str, timestamp: &'a str, trace_id: &'a str) -> ProblemBody<'a> {
        ProblemBody {
            problem: self,
            instance,
            timestamp,
            trace_id,
        }
    }
}

pub struct ProblemBody<'a> {
    problem: &'a Problem,
    instance: &'a str,
    timestamp: &'a str,
    trace_id: &'a str,
}

impl Serialize for ProblemBody<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let p = self.problem;
        let mut map = s.serialize_map(None)?;
        map.serialize_entry("type", &format!("{TYPE_BASE}{}", p.slug))?;
        map.serialize_entry("title", &p.title)?;
        map.serialize_entry("status", &p.status.as_u16())?;
        if let Some(detail) = &p.detail {
            map.serialize_entry("detail", detail)?;
        }
        map.serialize_entry("instance", self.instance)?;
        map.serialize_entry("timestamp", self.timestamp)?;
        map.serialize_entry("traceId", self.trace_id)?;
        for (key, value) in &p.extensions {
            map.serialize_entry(key, value)?;
        }
        if let Some(errors) = &p.errors {
            map.serialize_entry("errors", &OrderedErrors(errors))?;
        }
        map.end()
    }
}

struct OrderedErrors<'a>(&'a FieldErrors);

impl Serialize for OrderedErrors<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (field, messages) in self.0 {
            map.serialize_entry(field, messages)?;
        }
        map.end()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// An expected failure with its own problem (not found, conflict, validation, …).
    #[error("{} {}", .0.status, .0.slug)]
    Problem(Box<Problem>),
    #[error("database error: {0}")]
    Database(#[from] sea_orm::DbErr),
    #[error("{0}")]
    Internal(String),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    /// The problem this error renders as; unexpected failures are logged here.
    pub fn into_problem(self) -> Problem {
        match self {
            Self::Problem(problem) => *problem,
            // PostgreSQL numeric_value_out_of_range, e.g. an amount wider than NUMERIC(20,4).
            Self::Database(e) if sqlstate(&e).as_deref() == Some("22003") => Problem::value_out_of_range(),
            other => {
                tracing::error!(error = %other, "Unhandled error");
                Problem::internal()
            }
        }
    }
}

/// The PostgreSQL SQLSTATE of a failed statement, if the database reported one.
fn sqlstate(error: &sea_orm::DbErr) -> Option<String> {
    use sea_orm::{DbErr, RuntimeErr};
    match error {
        DbErr::Exec(RuntimeErr::SqlxError(e)) | DbErr::Query(RuntimeErr::SqlxError(e)) => match e.as_ref() {
            sqlx::Error::Database(e) => e.code().map(|c| c.into_owned()),
            _ => None,
        },
        _ => None,
    }
}

impl From<Problem> for AppError {
    fn from(problem: Problem) -> Self {
        Self::Problem(Box::new(problem))
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let mut response = self.status.into_response();
        response.extensions_mut().insert(self);
        response
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        self.into_problem().into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_has_the_standard_members_then_extensions_then_errors() {
        let mut problem = Problem::new(
            StatusCode::NOT_FOUND,
            "x-not-found",
            "X not found",
            "gone".to_owned(),
        )
        .with("xId", "42");
        problem.errors = Some(vec![("name".into(), vec!["must not be blank".into()])]);
        let json = serde_json::to_string(&problem.body("/x/42", "2026-01-01T00:00:00Z", "t-1")).unwrap();
        assert_eq!(
            json,
            r#"{"type":"https://api.demo/errors/x-not-found","title":"X not found","status":404,"detail":"gone","instance":"/x/42","timestamp":"2026-01-01T00:00:00Z","traceId":"t-1","xId":"42","errors":{"name":["must not be blank"]}}"#
        );
    }

    #[test]
    fn internal_problems_have_no_detail() {
        let problem = AppError::internal("secret detail").into_problem();
        assert_eq!(problem.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(problem.detail, None);
    }

    #[test]
    #[should_panic(expected = "collides")]
    fn extensions_cannot_redefine_standard_members() {
        let _ = Problem::internal().with("status", "x");
    }

    #[test]
    fn bare_statuses_map_to_generic_problems() {
        assert_eq!(
            Problem::for_status(StatusCode::METHOD_NOT_ALLOWED).slug,
            "method-not-allowed"
        );
        assert_eq!(Problem::for_status(StatusCode::FORBIDDEN).slug, "http-error");
    }
}
