//! Access-token (JWT bearer) authentication against an OpenID Connect provider (Keycloak under the AppHost).
//! Off unless `Auth:Authority` is set. When on, every request needs a valid token except health probes and the
//! API description, and a request that is not a read (anything but GET, HEAD and OPTIONS, or the search, which
//! reads with a POST body) also needs the role `admin` from the token's `roles` claim.
//!
//! The discovery document and signing keys are fetched on first use, refetched when a token names an unknown key
//! (at most every 30 s) and refreshed daily, like the ASP.NET Core JwtBearer handler.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::config::AuthSettings;
use crate::error::Problem;

pub const ADMIN_ROLE: &str = "admin";
/// ASP.NET Core's default clock skew.
const LEEWAY_SECONDS: u64 = 300;
const MIN_REFETCH_INTERVAL: Duration = Duration::from_secs(30);
const MAX_KEY_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const ASYMMETRIC: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

pub struct Authenticator {
    authority: String,
    audience: String,
    /// Whether `/openapi/v1.json` and `/scalar` are mapped (and therefore anonymous).
    docs_enabled: bool,
    http: reqwest::Client,
    metadata: Mutex<Cached>,
}

#[derive(Default)]
struct Cached {
    keys: Option<Arc<SigningKeys>>,
    fetched_at: Option<Instant>,
}

struct SigningKeys {
    issuer: String,
    jwks: JwkSet,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
}

#[derive(Deserialize)]
struct Claims {
    #[serde(default)]
    roles: Roles,
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Roles {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl Roles {
    fn contains(&self, role: &str) -> bool {
        match self {
            Roles::None => false,
            Roles::One(r) => r == role,
            Roles::Many(rs) => rs.iter().any(|r| r == role),
        }
    }
}

#[derive(Debug)]
enum Failure {
    /// No bearer token: challenge without an error code.
    Missing,
    /// A token that does not validate.
    Invalid,
    /// The provider's metadata could not be loaded: the request cannot be judged.
    Metadata(String),
}

impl Authenticator {
    pub fn new(settings: &AuthSettings, docs_enabled: bool) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("the HTTP client configuration is static");
        Self {
            authority: settings.authority.clone(),
            audience: settings.audience.clone(),
            docs_enabled,
            http,
            metadata: Mutex::new(Cached::default()),
        }
    }

    fn is_anonymous(&self, path: &str) -> bool {
        matches!(path, "/health" | "/health/live" | "/health/ready")
            || (self.docs_enabled
                && (path == "/openapi/v1.json" || path == "/scalar" || path.starts_with("/scalar/")))
    }

    async fn authenticate(&self, token: &str) -> Result<Claims, Failure> {
        let header = jsonwebtoken::decode_header(token).map_err(|_| Failure::Invalid)?;
        if !ASYMMETRIC.contains(&header.alg) {
            return Err(Failure::Invalid);
        }
        let mut keys = self.keys(false).await?;
        if let Some(kid) = header.kid.as_deref()
            && keys.jwks.find(kid).is_none()
        {
            keys = self.keys(true).await?;
        }

        let mut validation = Validation::new(header.alg);
        validation.leeway = LEEWAY_SECONDS;
        validation.validate_nbf = true;
        validation.set_issuer(&[&keys.issuer]);
        // `aud` is always required and checked: a token issued to another client of the provider is refused.
        validation.set_audience(&[&self.audience]);
        validation.set_required_spec_claims(&["exp", "aud"]);

        let candidates: Vec<_> = match header.kid.as_deref() {
            Some(kid) => keys.jwks.find(kid).into_iter().collect(),
            None => keys.jwks.keys.iter().collect(),
        };
        for jwk in candidates {
            let Ok(key) = DecodingKey::from_jwk(jwk) else {
                continue;
            };
            if let Ok(data) = jsonwebtoken::decode::<Claims>(token, &key, &validation) {
                return Ok(data.claims);
            }
        }
        Err(Failure::Invalid)
    }

    /// The cached keys, loading them when absent or stale; `unknown_kid` forces a refetch (rate-limited).
    async fn keys(&self, unknown_kid: bool) -> Result<Arc<SigningKeys>, Failure> {
        let mut cached = self.metadata.lock().await;
        let age = cached.fetched_at.map(|t| t.elapsed());
        let refetch = match (&cached.keys, age) {
            (None, _) | (_, None) => true,
            (Some(_), Some(age)) => age >= MAX_KEY_AGE || (unknown_kid && age >= MIN_REFETCH_INTERVAL),
        };
        if refetch {
            match self.fetch().await {
                Ok(keys) => {
                    cached.keys = Some(Arc::new(keys));
                    cached.fetched_at = Some(Instant::now());
                }
                // Keys already loaded stay in use while the provider is unreachable.
                Err(e) if cached.keys.is_some() => {
                    tracing::warn!(error = %e, "Refreshing the signing keys failed");
                    cached.fetched_at = Some(Instant::now());
                }
                Err(e) => return Err(Failure::Metadata(e)),
            }
        }
        Ok(cached.keys.clone().expect("loaded above"))
    }

    async fn fetch(&self) -> Result<SigningKeys, String> {
        let url = format!("{}/.well-known/openid-configuration", self.authority);
        let discovery: Discovery = self.get_json(&url).await?;
        let jwks: JwkSet = self.get_json(&discovery.jwks_uri).await?;
        Ok(SigningKeys {
            issuer: discovery.issuer,
            jwks,
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| format!("GET {url}: {e}"))?;
        let response = response
            .error_for_status()
            .map_err(|e| format!("GET {url}: {e}"))?;
        response.json().await.map_err(|e| format!("GET {url}: {e}"))
    }
}

fn bearer_token(request: &Request) -> Option<&str> {
    let value = request.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// Reads that may carry a body: the search filters with POST.
fn is_read(method: &Method, path: &str) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
        || (*method == Method::POST && path == "/subscriptions/search")
}

fn challenge(failure: &Failure) -> Response {
    let value = match failure {
        Failure::Invalid => r#"Bearer error="invalid_token""#,
        _ => "Bearer",
    };
    let mut response = Problem::for_status(StatusCode::UNAUTHORIZED).into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(value));
    response
}

pub async fn middleware(State(auth): State<Arc<Authenticator>>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if auth.is_anonymous(path) {
        return next.run(request).await;
    }
    let claims = match bearer_token(&request) {
        None => Err(Failure::Missing),
        Some(token) => auth.authenticate(token).await,
    };
    let claims = match claims {
        Ok(claims) => claims,
        Err(Failure::Metadata(e)) => {
            tracing::error!(error = %e, "Loading the identity provider metadata failed");
            return Problem::internal().into_response();
        }
        Err(failure) => return challenge(&failure),
    };
    if !is_read(request.method(), path) && !claims.roles.contains(ADMIN_ROLE) {
        return Problem::for_status(StatusCode::FORBIDDEN).into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_may_be_a_string_or_an_array() {
        let claims: Claims = serde_json::from_str(r#"{"roles":"admin"}"#).unwrap();
        assert!(claims.roles.contains("admin"));
        let claims: Claims = serde_json::from_str(r#"{"roles":["viewer","admin"]}"#).unwrap();
        assert!(claims.roles.contains("admin"));
        let claims: Claims = serde_json::from_str(r#"{"sub":"x"}"#).unwrap();
        assert!(!claims.roles.contains("admin"));
    }

    #[test]
    fn the_search_is_a_read_despite_its_method() {
        assert!(is_read(&Method::GET, "/subscriptions/1"));
        assert!(is_read(&Method::POST, "/subscriptions/search"));
        assert!(!is_read(&Method::POST, "/subscriptions"));
        assert!(!is_read(&Method::DELETE, "/subscriptions/1"));
    }

    #[test]
    fn documentation_is_anonymous_only_when_mapped() {
        let settings = AuthSettings {
            authority: "https://idp".into(),
            audience: "api".into(),
        };
        let on = Authenticator::new(&settings, true);
        let off = Authenticator::new(&settings, false);
        assert!(on.is_anonymous("/health/ready") && off.is_anonymous("/health"));
        assert!(on.is_anonymous("/scalar") && !off.is_anonymous("/scalar"));
        assert!(!on.is_anonymous("/healthz") && !on.is_anonymous("/plans"));
    }
}
