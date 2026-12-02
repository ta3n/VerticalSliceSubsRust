use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::support::*;

async fn reset() {
    execute("TRUNCATE invoices, subscriptions").await;
}

fn starting(name: &str, start: &'static str) -> Value {
    NewSubscription {
        name: name.into(),
        start,
        ..Default::default()
    }
    .json()
}

#[tokio::test]
async fn an_empty_or_missing_body_returns_the_first_unfiltered_page_newest_start_date_first() {
    let app = TestApp::new().await;
    reset().await;
    let oldest = id(&app.create_subscription(&starting("A", "2026-01-01")).await);
    let newest = id(&app.create_subscription(&starting("B", "2026-03-01")).await);
    let middle = id(&app.create_subscription(&starting("C", "2026-02-01")).await);

    let no_body = app.post("/subscriptions/search").await;
    assert_eq!(no_body.status, StatusCode::OK, "{}", no_body.text());
    assert_eq!(
        ids(&no_body.json()),
        [newest.clone(), middle.clone(), oldest.clone()]
    );

    let empty_object = app.post_json("/subscriptions/search", &json!({})).await.json();
    assert_eq!(
        ids(&empty_object),
        [newest.clone(), middle.clone(), oldest.clone()]
    );
    assert_eq!(empty_object["nextCursor"], Value::Null);
}

#[tokio::test]
async fn filters_by_status() {
    let app = TestApp::new().await;
    reset().await;
    let active = id(&app.create_subscription(&subscription()).await);
    let canceled = id(&app.create_subscription(&subscription()).await);
    let paused = id(&app.create_subscription(&subscription()).await);
    app.delete(&format!("/subscriptions/{canceled}")).await;
    app.post(&format!("/subscriptions/{paused}/pause")).await;

    for (status, expected) in [("ACTIVE", &active), ("CANCELED", &canceled), ("PAUSED", &paused)] {
        let page = app
            .post_json("/subscriptions/search", &json!({ "status": status }))
            .await
            .json();
        assert_eq!(ids(&page), std::slice::from_ref(expected), "{status}");
    }
}

#[tokio::test]
async fn pages_through_all_rows_with_the_cursor_without_gaps_or_duplicates_including_start_date_ties() {
    let app = TestApp::new().await;
    reset().await;
    // Pairs share a start date so the id tiebreaker is exercised.
    const STARTS: [&str; 7] = [
        "2026-01-10",
        "2026-01-10",
        "2026-01-11",
        "2026-01-11",
        "2026-01-12",
        "2026-01-12",
        "2026-01-13",
    ];
    let mut created = Vec::new();
    for (i, start) in STARTS.into_iter().enumerate() {
        created.push(id(&app
            .create_subscription(&starting(&format!("S{i}"), start))
            .await));
    }

    let (mut seen, mut cursor, mut pages) = (Vec::new(), Value::Null, 0);
    loop {
        let page = app
            .post_json("/subscriptions/search", &json!({ "limit": 3, "cursor": cursor }))
            .await
            .json();
        seen.extend(ids(&page));
        cursor = page["nextCursor"].clone();
        pages += 1;
        if cursor.is_null() || pages >= 10 {
            break;
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(seen.len(), 7);
    let mut sorted_seen = seen.clone();
    sorted_seen.sort();
    sorted_seen.dedup();
    created.sort();
    assert_eq!(sorted_seen, created, "no gaps, no duplicates");
}

#[tokio::test]
async fn out_of_range_limits_fall_back_to_the_default_of_20() {
    let app = TestApp::new().await;
    reset().await;
    for i in 0..22 {
        app.create_subscription(&starting(&format!("S{i}"), "2026-05-05"))
            .await;
    }
    for limit in [0, -5, 101, 100_000] {
        let page = app
            .post_json("/subscriptions/search", &json!({ "limit": limit }))
            .await
            .json();
        assert_eq!(ids(&page).len(), 20, "limit {limit}");
        assert_ne!(page["nextCursor"], Value::Null);
    }
}

#[tokio::test]
async fn an_unknown_status_is_a_400_problem() {
    let app = TestApp::new().await;
    for status in ["active", "DELETED", "ACTIVE' OR '1'='1"] {
        let problem = app
            .post_json("/subscriptions/search", &json!({ "status": status }))
            .await
            .problem(StatusCode::BAD_REQUEST, "invalid-subscription-status");
        assert!(problem["detail"].as_str().unwrap().contains(status), "{problem}");
    }
}

#[tokio::test]
async fn a_malformed_cursor_is_a_400_problem() {
    let app = TestApp::new().await;
    for cursor in ["garbage!!", "bm9waXBl"] {
        app.post_json("/subscriptions/search", &json!({ "cursor": cursor }))
            .await
            .problem(StatusCode::BAD_REQUEST, "invalid-cursor");
    }
}
