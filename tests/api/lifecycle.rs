use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::Value;
use uuid::Uuid;

use crate::support::*;

#[tokio::test]
async fn pause_then_resume_updates_the_status_and_the_next_read_sees_it() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    assert_eq!(
        app.post(&format!("/subscriptions/{id}/pause")).await.json()["status"],
        3
    );
    assert_eq!(app.get(&format!("/subscriptions/{id}")).await.json()["status"], 3);
    assert_eq!(
        app.post(&format!("/subscriptions/{id}/resume")).await.json()["status"],
        1
    );
    assert_eq!(app.get(&format!("/subscriptions/{id}")).await.json()["status"], 1);
}

#[tokio::test]
async fn pausing_a_paused_subscription_is_a_409_naming_both_states() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    app.post(&format!("/subscriptions/{id}/pause")).await;
    let problem = app
        .post(&format!("/subscriptions/{id}/pause"))
        .await
        .problem(StatusCode::CONFLICT, "invalid-subscription-transition");
    assert_eq!(problem["from"], "PAUSED");
    assert_eq!(problem["to"], "PAUSED");
}

#[tokio::test]
async fn resuming_an_active_subscription_is_a_409() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    app.post(&format!("/subscriptions/{id}/resume"))
        .await
        .problem(StatusCode::CONFLICT, "invalid-subscription-transition");
}

#[tokio::test]
async fn a_canceled_subscription_cannot_be_paused_resumed_or_renewed() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    app.delete(&format!("/subscriptions/{id}")).await;
    for action in ["pause", "resume", "renew"] {
        app.post(&format!("/subscriptions/{id}/{action}"))
            .await
            .problem(StatusCode::CONFLICT, "invalid-subscription-transition");
    }
}

#[tokio::test]
async fn lifecycle_actions_on_an_unknown_subscription_are_404() {
    let app = TestApp::new().await;
    for action in ["pause", "resume", "renew"] {
        app.post(&format!("/subscriptions/{}/{action}", Uuid::new_v4()))
            .await
            .problem(StatusCode::NOT_FOUND, "subscription-not-found");
    }
}

#[tokio::test]
async fn renew_issues_an_open_usd_invoice_for_the_period_just_entered() {
    let app = TestApp::new().await;
    let body = NewSubscription {
        price: "12.5",
        start: "2026-09-05",
        trial: Some("2026-09-12"),
        ..Default::default()
    };
    let id = id(&app.create_subscription(&body.json()).await);

    let response = app.post(&format!("/subscriptions/{id}/renew")).await;
    assert_eq!(response.status, StatusCode::OK);
    let result = response.json();
    assert_eq!(crate::support::id(&result["subscription"]), id);
    let invoice = &result["invoice"];
    assert_eq!(invoice["subscriptionId"], id.as_str());
    assert_eq!(dec(&invoice["amount"]), d("12.5"));
    assert_eq!(invoice["currency"], "USD");
    assert_eq!(invoice["periodStart"], "2026-09-12");
    assert_eq!(invoice["periodEnd"], "2026-10-12");
    assert_eq!(invoice["status"], 1);
    assert_eq!(invoice["statusLabel"], "OPEN");
    assert!(invoice["issuedAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(invoice["paidAt"], Value::Null);

    // Renewing again continues from the previous period end.
    let second = app.post(&format!("/subscriptions/{id}/renew")).await.json()["invoice"].clone();
    assert_eq!(second["periodStart"], "2026-10-12");
    assert_eq!(second["periodEnd"], "2026-11-12");
}

#[tokio::test]
async fn invoices_are_listed_newest_first_fetchable_and_payable_exactly_once() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    let first = app.post(&format!("/subscriptions/{id}/renew")).await.json()["invoice"].clone();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let second = app.post(&format!("/subscriptions/{id}/renew")).await.json()["invoice"].clone();

    let list = app.get(&format!("/subscriptions/{id}/invoices")).await.json();
    assert_eq!(
        ids(&list),
        [crate::support::id(&second), crate::support::id(&first)]
    );

    let invoice_id = crate::support::id(&first);
    assert_eq!(
        app.get(&format!("/invoices/{invoice_id}")).await.json()["statusLabel"],
        "OPEN"
    );
    let paid = app.post(&format!("/invoices/{invoice_id}/pay")).await.json();
    assert_eq!(paid["status"], 2);
    assert_eq!(paid["statusLabel"], "PAID");
    assert_ne!(paid["paidAt"], Value::Null);

    let again = app
        .post(&format!("/invoices/{invoice_id}/pay"))
        .await
        .problem(StatusCode::CONFLICT, "invoice-not-payable");
    assert_eq!(again["invoiceStatus"], "PAID");
}

#[tokio::test]
async fn concurrent_payments_of_one_invoice_succeed_exactly_once() {
    let app = TestApp::new().await;
    let (_, invoice) = app.renewed_subscription(&subscription()).await;
    let statuses = app
        .concurrently(8, Method::POST, &format!("/invoices/{}/pay", id(&invoice)))
        .await;
    assert_eq!(
        statuses.iter().filter(|s| **s == StatusCode::OK).count(),
        1,
        "{statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|s| **s == StatusCode::CONFLICT).count(),
        7,
        "{statuses:?}"
    );
}

#[tokio::test]
async fn unknown_invoice_and_unknown_subscription_invoices_are_404() {
    let app = TestApp::new().await;
    app.get(&format!("/invoices/{}", Uuid::new_v4()))
        .await
        .problem(StatusCode::NOT_FOUND, "invoice-not-found");
    app.post(&format!("/invoices/{}/pay", Uuid::new_v4()))
        .await
        .problem(StatusCode::NOT_FOUND, "invoice-not-found");
    app.get(&format!("/subscriptions/{}/invoices", Uuid::new_v4()))
        .await
        .problem(StatusCode::NOT_FOUND, "subscription-not-found");
}

#[tokio::test]
async fn a_subscription_without_invoices_lists_an_empty_page() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    assert!(ids(&app.get(&format!("/subscriptions/{id}/invoices")).await.json()).is_empty());
}

#[tokio::test]
async fn a_renewal_price_beyond_the_invoice_column_is_a_400_and_leaves_the_period_untouched() {
    let app = TestApp::new().await;
    // 20 integer digits fit the subscription price column but not invoices.amount NUMERIC(20,4).
    let body = NewSubscription {
        price: "12345678901234567890",
        ..Default::default()
    };
    let id = id(&app.create_subscription(&body.json()).await);
    app.post(&format!("/subscriptions/{id}/renew"))
        .await
        .problem(StatusCode::BAD_REQUEST, "value-out-of-range");
    // The transaction rolled back as a whole.
    assert!(ids(&app.get(&format!("/subscriptions/{id}/invoices")).await.json()).is_empty());
}
