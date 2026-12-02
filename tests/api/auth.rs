//! Access-token authentication against a stand-in OpenID Connect provider (discovery document + JWKS) that
//! signs tokens like Keycloak: RS256, `roles` claim, issuer = the realm URL.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::*;

const PRIVATE_KEY: &[u8] = include_bytes!("fixtures/oidc-signing-key.pem");
const MODULUS: &str = include_str!("fixtures/oidc-signing-key.n");
const KID: &str = "test-key";
const AUDIENCE: &str = "api";

struct Provider {
    authority: String,
    jwks_fetches: Arc<AtomicUsize>,
}

impl Provider {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = format!("http://{}/realms/subscriptions", listener.local_addr().unwrap());
        let jwks_fetches = Arc::new(AtomicUsize::new(0));
        let discovery =
            json!({ "issuer": authority, "jwks_uri": format!("{authority}/protocol/openid-connect/certs") });
        let jwks = json!({ "keys": [{ "kty": "RSA", "kid": KID, "use": "sig", "alg": "RS256", "n": MODULUS.trim(), "e": "AQAB" }] });
        let fetches = jwks_fetches.clone();
        let router = Router::new()
            .route(
                "/realms/subscriptions/.well-known/openid-configuration",
                get(move || async move { axum::Json(discovery) }),
            )
            .route(
                "/realms/subscriptions/protocol/openid-connect/certs",
                get(move || async move {
                    fetches.fetch_add(1, Ordering::SeqCst);
                    axum::Json(jwks)
                }),
            );
        tokio::spawn(axum::serve(listener, router).into_future());
        Self {
            authority,
            jwks_fetches,
        }
    }

    fn claims(&self, roles: &[&str]) -> Value {
        let now = chrono::Utc::now().timestamp();
        json!({ "iss": self.authority, "aud": AUDIENCE, "sub": Uuid::new_v4(), "iat": now, "nbf": now,
                "exp": now + 300, "roles": roles, "preferred_username": "someone" })
    }

    fn sign(claims: &Value, kid: &str) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.into());
        jsonwebtoken::encode(&header, claims, &EncodingKey::from_rsa_pem(PRIVATE_KEY).unwrap()).unwrap()
    }

    fn token(&self, roles: &[&str]) -> String {
        Self::sign(&self.claims(roles), KID)
    }

    async fn secured_app(&self) -> TestApp {
        TestApp::with(Options {
            redis: false,
            billing: false,
            env: vec![
                ("Auth__Authority", self.authority.clone()),
                ("Auth__Audience", AUDIENCE.into()),
                ("Auth__RequireHttpsMetadata", "false".into()),
                ("OpenApi__Enabled", "true".into()),
            ],
            ..Default::default()
        })
        .await
    }
}

fn with_token(method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    match body {
        Some(json) => request
            .header("content-type", "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
        None => request.body(Body::empty()).unwrap(),
    }
}

fn new_plan() -> Value {
    json!({ "code": format!("auth-{}", &Uuid::new_v4().simple().to_string()[..12]), "name": "Auth plan",
            "amount": 10, "currency": "USD", "interval": "MONTH", "trialDays": 0 })
}

#[tokio::test]
async fn requests_need_a_valid_token_but_health_and_documentation_stay_anonymous() {
    let provider = Provider::start().await;
    let app = provider.secured_app().await;

    let anonymous = app.get("/plans").await;
    anonymous.problem(StatusCode::UNAUTHORIZED, "http-error");
    assert_eq!(anonymous.header("www-authenticate"), Some("Bearer"));

    let forged = app
        .send(with_token(Method::GET, "/plans", Some("not.a.token"), None))
        .await;
    forged.problem(StatusCode::UNAUTHORIZED, "http-error");
    assert_eq!(
        forged.header("www-authenticate"),
        Some(r#"Bearer error="invalid_token""#)
    );

    for path in ["/health/live", "/health/ready", "/openapi/v1.json", "/scalar"] {
        assert_eq!(app.get(path).await.status, StatusCode::OK, "{path}");
    }
    // Unknown routes are not anonymous: no probing without a token.
    assert_eq!(app.get("/nope").await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_viewer_may_read_but_not_write() {
    let provider = Provider::start().await;
    let app = provider.secured_app().await;
    let viewer = provider.token(&["viewer"]);

    assert_eq!(
        app.send(with_token(Method::GET, "/plans", Some(&viewer), None))
            .await
            .status,
        StatusCode::OK
    );
    app.send(with_token(
        Method::POST,
        "/plans",
        Some(&viewer),
        Some(new_plan()),
    ))
    .await
    .problem(StatusCode::FORBIDDEN, "http-error");
    // The search is a POST because it takes a body, but it only reads.
    let search = app
        .send(with_token(
            Method::POST,
            "/subscriptions/search",
            Some(&viewer),
            Some(json!({})),
        ))
        .await;
    assert_eq!(search.status, StatusCode::OK);
}

#[tokio::test]
async fn an_admin_may_write() {
    let provider = Provider::start().await;
    let app = provider.secured_app().await;
    let admin = provider.token(&["admin"]);
    let created = app
        .send(with_token(Method::POST, "/plans", Some(&admin), Some(new_plan())))
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    assert_eq!(
        app.send(with_token(Method::GET, "/plans", Some(&admin), None))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn tokens_that_do_not_validate_are_rejected() {
    let provider = Provider::start().await;
    let app = provider.secured_app().await;
    let with = |change: &dyn Fn(&mut Value)| {
        let mut claims = provider.claims(&["admin"]);
        change(&mut claims);
        Provider::sign(&claims, KID)
    };
    let now = chrono::Utc::now().timestamp();
    let rejected = [
        (
            "expired beyond the clock skew",
            with(&|c| c["exp"] = json!(now - 600)),
        ),
        ("another audience", with(&|c| c["aud"] = json!("someone-else"))),
        (
            "no audience",
            with(&|c| _ = c.as_object_mut().unwrap().remove("aud")),
        ),
        (
            "another issuer",
            with(&|c| c["iss"] = json!("https://evil.example/realms/subscriptions")),
        ),
        (
            "no expiry",
            with(&|c| _ = c.as_object_mut().unwrap().remove("exp")),
        ),
        ("a tampered payload", {
            let token = provider.token(&["viewer"]);
            let parts: Vec<&str> = token.split('.').collect();
            let forged = base64_url(&provider.claims(&["admin"]).to_string());
            format!("{}.{}.{}", parts[0], forged, parts[2])
        }),
        ("a symmetric algorithm", {
            let mut header = Header::new(Algorithm::HS256);
            header.kid = Some(KID.into());
            jsonwebtoken::encode(
                &header,
                &provider.claims(&["admin"]),
                &EncodingKey::from_secret(b"guessable").unwrap(),
            )
            .unwrap()
        }),
    ];
    for (case, token) in rejected {
        let response = app
            .send(with_token(Method::GET, "/plans", Some(&token), None))
            .await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{case}");
    }
    // Within the 5-minute clock skew, an expired token still passes (as in ASP.NET Core).
    let recent = with(&|c| c["exp"] = json!(now - 60));
    assert_eq!(
        app.send(with_token(Method::GET, "/plans", Some(&recent), None))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn unknown_signing_keys_do_not_hammer_the_provider() {
    let provider = Provider::start().await;
    let app = provider.secured_app().await;
    let unknown = Provider::sign(&provider.claims(&["admin"]), "rotated-away");
    for _ in 0..5 {
        let response = app
            .send(with_token(Method::GET, "/plans", Some(&unknown), None))
            .await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(
        provider.jwks_fetches.load(Ordering::SeqCst),
        1,
        "keys are refetched at most every 30 s"
    );
}

#[tokio::test]
async fn an_unreachable_provider_is_a_500_not_a_401() {
    let app = TestApp::with(Options {
        redis: false,
        billing: false,
        env: vec![
            (
                "Auth__Authority",
                "http://127.0.0.1:1/realms/subscriptions".into(),
            ),
            ("Auth__Audience", AUDIENCE.into()),
            ("Auth__RequireHttpsMetadata", "false".into()),
        ],
        ..Default::default()
    })
    .await;
    let token = Provider::sign(&json!({ "exp": chrono::Utc::now().timestamp() + 60 }), KID);
    app.send(with_token(Method::GET, "/plans", Some(&token), None))
        .await
        .problem(StatusCode::INTERNAL_SERVER_ERROR, "internal");
}

#[tokio::test]
async fn without_an_authority_the_api_stays_open() {
    let app = TestApp::new().await;
    assert_eq!(app.get("/plans").await.status, StatusCode::OK);
}

fn base64_url(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
}
