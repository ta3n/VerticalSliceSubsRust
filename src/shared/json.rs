//! JSON request bodies bound like ASP.NET Core minimal APIs bind them:
//!
//! * an empty body is `None` for an optional body, 400 `malformed-request` for a required one (whatever the
//!   `Content-Type`: like `CanHaveBody`, the type is only checked when there is a body);
//! * a non-JSON `Content-Type` (anything but `application/json` or `*/*+json`) is 415;
//! * unparsable JSON or a value of the wrong type is 400 `malformed-request`;
//! * top-level property names match case-insensitively (System.Text.Json web defaults).

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::{StatusCode, header};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{AppError, Problem};

/// A request body type and its canonical (camelCase) property names.
pub trait RequestBody: DeserializeOwned {
    const FIELDS: &'static [&'static str];
}

/// A required JSON body.
pub struct Json<T>(pub T);

/// An optional JSON body: `None` when the request has no body.
pub struct OptionalJson<T>(pub Option<T>);

impl<S: Send + Sync, T: RequestBody> FromRequest<S> for Json<T> {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (is_json, body) = read(req, state).await?;
        // Like ASP.NET Core, the content type is only checked when there is a body to read.
        if body.is_empty() {
            return Err(Problem::malformed_request().into());
        }
        if !is_json {
            return Err(Problem::for_status(StatusCode::UNSUPPORTED_MEDIA_TYPE).into());
        }
        parse(&body).map(Json)
    }
}

impl<S: Send + Sync, T: RequestBody> FromRequest<S> for OptionalJson<T> {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (is_json, body) = read(req, state).await?;
        if body.is_empty() {
            return Ok(Self(None));
        }
        if !is_json {
            return Err(Problem::for_status(StatusCode::UNSUPPORTED_MEDIA_TYPE).into());
        }
        parse(&body).map(|v| Self(Some(v)))
    }
}

async fn read<S: Send + Sync>(req: Request, state: &S) -> Result<(bool, Bytes), AppError> {
    let is_json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(is_json_content_type);
    let body = Bytes::from_request(req, state)
        .await
        .map_err(|_| Problem::malformed_request())?;
    Ok((is_json, body))
}

pub fn is_json_content_type(value: &str) -> bool {
    let mime = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match mime.split_once('/') {
        Some((_, subtype)) => mime == "application/json" || subtype.ends_with("+json"),
        None => false,
    }
}

pub fn parse<T: RequestBody>(body: &[u8]) -> Result<T, AppError> {
    let mut value: Value = serde_json::from_slice(body).map_err(|_| Problem::malformed_request())?;
    if let Value::Object(map) = &mut value {
        let folded = std::mem::take(map)
            .into_iter()
            .map(
                |(key, v)| match T::FIELDS.iter().find(|f| f.eq_ignore_ascii_case(&key)) {
                    Some(canonical) => ((*canonical).to_owned(), v),
                    None => (key, v),
                },
            )
            .collect();
        *map = folded;
    }
    T::deserialize(value).map_err(|_| Problem::malformed_request().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use serde::Deserialize;
    use std::str::FromStr;

    #[derive(Deserialize, Debug)]
    #[serde(rename_all = "camelCase")]
    struct Body {
        service_name: Option<String>,
        price: Option<Decimal>,
        #[serde(default)]
        trial_days: i32,
    }

    impl RequestBody for Body {
        const FIELDS: &'static [&'static str] = &["serviceName", "price", "trialDays"];
    }

    #[test]
    fn property_names_are_case_insensitive_and_decimals_exact() {
        let body: Body =
            parse(br#"{"SERVICENAME":"a","Price":0.0000000000000000000000000001,"extra":1}"#).unwrap();
        assert_eq!(body.service_name.as_deref(), Some("a"));
        assert_eq!(
            body.price,
            Some(Decimal::from_str("0.0000000000000000000000000001").unwrap())
        );
        assert_eq!(body.trial_days, 0);
    }

    #[test]
    fn malformed_values_are_rejected() {
        assert!(parse::<Body>(b"{ not json").is_err());
        assert!(parse::<Body>(br#"{"price":"abc"}"#).is_err());
        assert!(parse::<Body>(br#"{"trialDays":null}"#).is_err());
        assert!(parse::<Body>(br#"{"trialDays":1.5}"#).is_err());
    }

    #[test]
    fn json_content_types() {
        assert!(is_json_content_type("application/json; charset=utf-8"));
        assert!(is_json_content_type("application/problem+json"));
        assert!(!is_json_content_type("text/plain"));
        assert!(!is_json_content_type("json"));
    }
}
