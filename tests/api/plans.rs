use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::*;

fn new_code() -> String {
    format!("plan-{}", &Uuid::new_v4().simple().to_string()[..12])
}

fn new_plan(code: &str, interval: &str, amount: &str, trial_days: i32) -> Value {
    json!({ "code": code, "name": "Test plan", "amount": number(amount), "currency": "USD",
            "interval": interval, "trialDays": trial_days })
}

fn codes(list: &Value) -> Vec<String> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["code"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_seeded_catalog_is_listed_ordered_by_code() {
    let app = TestApp::new().await;
    let list = app.get("/plans").await.json();
    let codes = codes(&list);
    for seeded in ["free", "pro-monthly", "pro-yearly"] {
        assert!(codes.iter().any(|c| c == seeded), "{seeded} in {codes:?}");
    }
    let mut ordered = codes.clone();
    ordered.sort();
    assert_eq!(codes, ordered);

    let pro_yearly = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "pro-yearly")
        .unwrap();
    assert_eq!(dec(&pro_yearly["amount"]), d("120"));
    assert_eq!(pro_yearly["interval"], "YEAR");
    assert_eq!(pro_yearly["trialDays"], 14);
    assert_eq!(pro_yearly["active"], true);
}

#[tokio::test]
async fn create_returns_201_with_location_and_the_plan_can_be_read_back() {
    let app = TestApp::new().await;
    let code = new_code();
    let response = app
        .post_json("/plans", &new_plan(&code, "YEAR", "99.5", 30))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.text());
    assert_eq!(
        response.header("location"),
        Some(format!("/plans/{code}").as_str())
    );

    let fetched = app.get(&format!("/plans/{code}")).await.json();
    assert_eq!(fetched["code"], code.as_str());
    assert_eq!(dec(&fetched["amount"]), d("99.5"));
    assert_eq!(fetched["interval"], "YEAR");
    assert_eq!(fetched["trialDays"], 30);
}

#[tokio::test]
async fn creating_a_duplicate_code_is_a_409_and_concurrent_duplicates_yield_exactly_one_201() {
    let app = TestApp::new().await;
    let code = new_code();
    assert_eq!(
        app.post_json("/plans", &new_plan(&code, "MONTH", "12", 14))
            .await
            .status,
        StatusCode::CREATED
    );
    let problem = app
        .post_json("/plans", &new_plan(&code, "MONTH", "12", 14))
        .await
        .problem(StatusCode::CONFLICT, "plan-already-exists");
    assert_eq!(problem["planCode"], code.as_str());

    let raced = new_plan(&new_code(), "MONTH", "12", 14);
    let responses = app
        .all(
            (0..8)
                .map(|_| json_request(Method::POST, "/plans", &raced))
                .collect(),
        )
        .await;
    assert_eq!(
        responses
            .iter()
            .filter(|r| r.status == StatusCode::CREATED)
            .count(),
        1
    );
    assert_eq!(
        responses
            .iter()
            .filter(|r| r.status == StatusCode::CONFLICT)
            .count(),
        7
    );
}

#[tokio::test]
async fn get_unknown_or_inactive_plan_is_404() {
    let app = TestApp::new().await;
    app.get("/plans/does-not-exist")
        .await
        .problem(StatusCode::NOT_FOUND, "plan-not-found");

    let code = new_code();
    app.post_json("/plans", &new_plan(&code, "MONTH", "12", 14)).await;
    sqlx::query("UPDATE plans SET active = false WHERE code = $1")
        .bind(&code)
        .execute(&mut db().await)
        .await
        .unwrap();
    app.get(&format!("/plans/{code}"))
        .await
        .problem(StatusCode::NOT_FOUND, "plan-not-found");
    assert!(!codes(&app.get("/plans").await.json()).contains(&code));
}

#[tokio::test]
async fn create_rejects_invalid_fields_by_name() {
    let cases = [
        (
            r#"{"code":"","name":"n","amount":1,"currency":"USD","interval":"MONTH","trialDays":0}"#,
            "code",
        ),
        (
            r#"{"code":"c","name":"","amount":1,"currency":"USD","interval":"MONTH","trialDays":0}"#,
            "name",
        ),
        (
            r#"{"code":"c","name":"n","currency":"USD","interval":"MONTH","trialDays":0}"#,
            "amount",
        ),
        (
            r#"{"code":"c","name":"n","amount":-1,"currency":"USD","interval":"MONTH","trialDays":0}"#,
            "amount",
        ),
        (
            r#"{"code":"c","name":"n","amount":1,"currency":"US","interval":"MONTH","trialDays":0}"#,
            "currency",
        ),
        (
            r#"{"code":"c","name":"n","amount":1,"currency":"USD","interval":"WEEK","trialDays":0}"#,
            "interval",
        ),
        (
            r#"{"code":"c","name":"n","amount":1,"currency":"USD","interval":"month","trialDays":0}"#,
            "interval",
        ),
        (
            r#"{"code":"c","name":"n","amount":1,"currency":"USD","interval":"MONTH","trialDays":-1}"#,
            "trialDays",
        ),
        (
            r#"{"code":"c","name":"n","amount":1,"currency":"USD","interval":"MONTH","trialDays":366}"#,
            "trialDays",
        ),
    ];
    let app = TestApp::new().await;
    for (body, field) in cases {
        let problem = app
            .post_raw("/plans", "application/json", body)
            .await
            .problem(StatusCode::BAD_REQUEST, "validation");
        assert!(problem["errors"].get(field).is_some(), "{field}: {problem}");
    }
}

#[tokio::test]
async fn create_rejects_overlong_code_and_name() {
    let app = TestApp::new().await;
    let body = json!({ "code": "c".repeat(65), "name": "n".repeat(201), "amount": 1, "currency": "USD", "interval": "MONTH" });
    let problem = app
        .post_json("/plans", &body)
        .await
        .problem(StatusCode::BAD_REQUEST, "validation");
    assert!(problem["errors"].get("code").is_some(), "{problem}");
    assert!(problem["errors"].get("name").is_some(), "{problem}");
}
