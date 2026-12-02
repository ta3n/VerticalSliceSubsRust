//! Path parameters whose binding failures are 400 `malformed-request` problems, as in the source API.

use axum::extract::{FromRequestParts, Path};
use axum::http::request::Parts;
use uuid::Uuid;

use crate::error::{AppError, Problem};

/// The single `{id}` segment of the route, parsed as a UUID.
pub struct PathId(pub Uuid);

impl<S: Send + Sync> FromRequestParts<S> for PathId {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(raw) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| Problem::malformed_request())?;
        Uuid::parse_str(&raw)
            .map(PathId)
            .map_err(|_| Problem::malformed_request().into())
    }
}

/// The single text segment of the route (e.g. a plan code).
pub struct PathText(pub String);

impl<S: Send + Sync> FromRequestParts<S> for PathText {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(raw) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| Problem::malformed_request())?;
        Ok(PathText(raw))
    }
}
