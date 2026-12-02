use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::*;

#[tokio::test]
async fn create_returns_201_with_location_and_the_original_contract_then_get_returns_the_same() {
    let app = TestApp::new().await;
    let response = app
        .post_json(
            "/subscriptions",
            &NewSubscription {
                trial: Some("2026-09-12"),
                ..Default::default()
            }
            .json(),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED);
    let created = response.json();
    let location = response.header("location").expect("Location").to_owned();
    assert_eq!(location, format!("/subscriptions/{}", id(&created)));
    assert_eq!(created["serviceName"], "Netflix");
    assert_eq!(dec(&created["price"]), d("99000"));
    assert_eq!(created["startDate"], "2026-09-05");
    assert_eq!(created["trialEndsAt"], "2026-09-12");
    assert_eq!(created["status"], 1);
    assert_eq!(
        created.as_object().unwrap().len(),
        6,
        "internal period columns are not exposed"
    );

    let fetched = app.get(&location).await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!(fetched.json().to_string(), created.to_string());
}

#[tokio::test]
async fn create_accepts_missing_and_explicit_null_trial_and_a_100_char_name() {
    let app = TestApp::new().await;
    let no_trial = app
        .create_subscription(
            &json!({ "serviceName": "n".repeat(100), "price": 1, "startDate": "2026-09-05" }),
        )
        .await;
    assert_eq!(no_trial["trialEndsAt"], Value::Null);
    let null_trial = app.create_subscription(&subscription()).await;
    assert_eq!(null_trial["trialEndsAt"], Value::Null);
}

#[tokio::test]
async fn create_preserves_the_smallest_positive_price_and_hostile_text_verbatim() {
    let app = TestApp::new().await;
    let response = app
        .post_raw(
            "/subscriptions",
            "application/json",
            r#"{"serviceName":"x'); DROP TABLE subscriptions;--","price":0.0000000000000000000000000001,"startDate":"2026-09-05"}"#,
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.text());
    let fetched = app
        .get(&format!("/subscriptions/{}", id(&response.json())))
        .await
        .json();
    assert_eq!(fetched["serviceName"], "x'); DROP TABLE subscriptions;--");
    assert_eq!(dec(&fetched["price"]), d("0.0000000000000000000000000001"));
}

#[tokio::test]
async fn create_rejects_invalid_fields_with_a_problem_naming_the_field() {
    let cases = [
        (
            r#"{"serviceName":"","price":1,"startDate":"2026-09-05"}"#,
            "serviceName",
        ),
        (r#"{"price":1,"startDate":"2026-09-05"}"#, "serviceName"),
        (
            r#"{"serviceName":"   ","price":1,"startDate":"2026-09-05"}"#,
            "serviceName",
        ),
        (
            r#"{"serviceName":"Netflix","price":0,"startDate":"2026-09-05"}"#,
            "price",
        ),
        (
            r#"{"serviceName":"Netflix","price":-5,"startDate":"2026-09-05"}"#,
            "price",
        ),
        (r#"{"serviceName":"Netflix","startDate":"2026-09-05"}"#, "price"),
        (r#"{"serviceName":"Netflix","price":1}"#, "startDate"),
        (
            r#"{"serviceName":"Netflix","price":1,"startDate":"2026-09-05","trialEndsAt":"2026-09-05"}"#,
            "trialEndsAt",
        ),
        (
            r#"{"serviceName":"Netflix","price":1,"startDate":"2026-09-05","trialEndsAt":"2026-09-01"}"#,
            "trialEndsAt",
        ),
    ];
    let app = TestApp::new().await;
    for (body, field) in cases {
        let response = app.post_raw("/subscriptions", "application/json", body).await;
        let problem = response.problem_at(StatusCode::BAD_REQUEST, "validation", "/subscriptions");
        let messages = problem["errors"][field]
            .as_array()
            .unwrap_or_else(|| panic!("{field} in {problem}"));
        assert!(!messages.is_empty(), "{body}");
    }
}

#[tokio::test]
async fn create_rejects_a_name_over_100_chars() {
    let app = TestApp::new().await;
    let response = app
        .post_json(
            "/subscriptions",
            &NewSubscription {
                name: "x".repeat(101),
                ..Default::default()
            }
            .json(),
        )
        .await;
    let problem = response.problem(StatusCode::BAD_REQUEST, "validation");
    assert!(problem["errors"].get("serviceName").is_some(), "{problem}");
}

#[tokio::test]
async fn create_rejects_malformed_bodies_with_400_problem() {
    let app = TestApp::new().await;
    for body in [
        "{ not json",
        r#"{"serviceName":"a","price":"abc","startDate":"2026-09-05"}"#,
        r#"{"serviceName":"a","price":1,"startDate":"05/09/2026"}"#,
        r#"{"serviceName":"a","price":1,"startDate":"2026-02-30"}"#,
        "",
    ] {
        let response = app.post_raw("/subscriptions", "application/json", body).await;
        response.problem(StatusCode::BAD_REQUEST, "malformed-request");
    }
}

#[tokio::test]
async fn create_rejects_a_non_json_content_type_with_415_problem() {
    let app = TestApp::new().await;
    let response = app.post_raw("/subscriptions", "text/plain", "x").await;
    response.problem(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported-media-type");
}

#[tokio::test]
async fn get_unknown_subscription_is_a_404_problem_carrying_the_id() {
    let app = TestApp::new().await;
    let id = Uuid::new_v4();
    let path = format!("/subscriptions/{id}");
    let problem = app
        .get(&path)
        .await
        .problem_at(StatusCode::NOT_FOUND, "subscription-not-found", &path);
    assert_eq!(problem["subscriptionId"], id.to_string());
}

#[tokio::test]
async fn malformed_ids_are_400_problems() {
    let app = TestApp::new().await;
    for (method, uri) in [
        (Method::GET, "/subscriptions/not-a-guid"),
        (Method::DELETE, "/subscriptions/not-a-guid"),
        (Method::POST, "/subscriptions/not-a-guid/pause"),
    ] {
        app.request(method, uri)
            .await
            .problem(StatusCode::BAD_REQUEST, "malformed-request");
    }
}

#[tokio::test]
async fn cancel_returns_204_keeps_the_row_and_a_second_cancel_is_400_with_the_legacy_message() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    let path = format!("/subscriptions/{id}");
    assert_eq!(app.delete(&path).await.status, StatusCode::NO_CONTENT);
    assert_eq!(app.get(&path).await.json()["status"], 2);

    let second = app
        .delete(&path)
        .await
        .problem(StatusCode::BAD_REQUEST, "subscription-already-canceled");
    assert_eq!(second["detail"], "Subscription already canceled.");
    assert_eq!(second["error"], "Subscription already canceled.");
}

#[tokio::test]
async fn cancel_unknown_subscription_is_404() {
    let app = TestApp::new().await;
    app.delete(&format!("/subscriptions/{}", Uuid::new_v4()))
        .await
        .problem(StatusCode::NOT_FOUND, "subscription-not-found");
}

#[tokio::test]
async fn overlapping_cancellations_serialise_exactly_one_succeeds() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    let statuses = app
        .concurrently(12, Method::DELETE, &format!("/subscriptions/{id}"))
        .await;
    assert_eq!(
        statuses.iter().filter(|s| **s == StatusCode::NO_CONTENT).count(),
        1,
        "{statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|s| **s == StatusCode::BAD_REQUEST).count(),
        11,
        "{statuses:?}"
    );
}
