//! The real gRPC client, wired from `Billing:GrpcAddress`: it reaches Billing, and Billing's failures and slowness
//! come back as problems instead of hanging.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use serde_json::Value;
use subscription_management::billing_proto::{RenewalQuoteReply, RenewalReply};
use uuid::Uuid;

use crate::support::*;

#[tokio::test]
async fn a_renewal_is_priced_by_the_quote_fetched_over_grpc() {
    let app = TestApp::new().await;
    app.billing.set_quote(|_| {
        Ok(RenewalQuoteReply {
            net: "12.5".into(),
            tax: "1.25".into(),
            total: "13.75".into(),
            tax_rate: "0.10".into(),
        })
    });
    let body = NewSubscription {
        price: "12.5",
        start: "2026-09-05",
        trial: Some("2026-09-12"),
        ..Default::default()
    };
    let id = id(&app.create_subscription(&body.json()).await);

    let response = app.post(&format!("/subscriptions/{id}/renewals")).await;
    assert_eq!(response.status, StatusCode::ACCEPTED);
    assert_eq!(dec(&response.json()["invoice"]["amount"]), d("13.75"));
    let calls = app.billing.quote_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].subscription_id, id);
    assert_eq!(calls[0].price, d("12.5"));
    assert_eq!(
        (calls[0].period_start.as_str(), calls[0].period_end.as_str()),
        ("2026-09-12", "2026-10-12")
    );
    assert_eq!(outbox_for(&id).await.len(), 1);
}

#[tokio::test]
async fn a_billing_that_does_not_answer_within_the_deadline_is_a_503_and_nothing_is_written() {
    let app = TestApp::new().await;
    app.billing.state().hang = true;
    let id = id(&app.create_subscription(&subscription()).await);

    let started = Instant::now();
    let response = app.post(&format!("/subscriptions/{id}/renewals")).await;
    let elapsed = started.elapsed();
    response.problem(StatusCode::SERVICE_UNAVAILABLE, "quote-unavailable");
    assert_eq!(
        app.billing.quote_calls().len(),
        1,
        "an expired deadline is not retried"
    );
    assert!(
        elapsed >= Duration::from_millis(1500) && elapsed <= Duration::from_secs(10),
        "{elapsed:?}"
    );
    assert!(ids(&app.get(&format!("/subscriptions/{id}/invoices")).await.json()).is_empty());
    assert!(outbox_for(&id).await.is_empty());
}

#[tokio::test]
async fn an_unreachable_billing_is_a_503_after_the_retries() {
    let app = TestApp::with(Options {
        redis: false,
        env: vec![("Billing__GrpcAddress", "http://127.0.0.1:1".into())],
        ..Default::default()
    })
    .await;
    let id = id(&app.create_subscription(&subscription()).await);
    app.post(&format!("/subscriptions/{id}/renewals"))
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE, "quote-unavailable");
    app.get(&format!("/invoices/{}/renewal", Uuid::new_v4()))
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE, "billing-unavailable");
    assert!(outbox_for(&id).await.is_empty());
}

#[tokio::test]
async fn renewal_status_is_read_over_grpc_and_not_found_becomes_a_404() {
    let app = TestApp::new().await;
    let (invoice_id, payment_id) = (Uuid::new_v4(), Uuid::new_v4());
    let path = format!("/invoices/{invoice_id}/renewal");
    app.get(&path)
        .await
        .problem(StatusCode::NOT_FOUND, "renewal-not-found");

    app.billing.state().renewals.insert(
        invoice_id.to_string(),
        RenewalReply {
            invoice_id: invoice_id.to_string(),
            subscription_id: Uuid::new_v4().to_string(),
            payment_id: payment_id.to_string(),
            state: "Completed".into(),
            failure_reason: String::new(),
            updated_at: "2026-09-30T12:00:01.0000000Z".into(),
        },
    );
    let renewal = app.get(&path).await.json();
    assert_eq!(app.billing.state().renewal_calls, 2);
    assert_eq!(renewal["invoiceId"], invoice_id.to_string());
    assert_eq!(renewal["paymentId"], payment_id.to_string());
    assert_eq!(renewal["state"], "Completed");
    assert_eq!(renewal["failureReason"], Value::Null);
    assert_eq!(renewal["updatedAt"], "2026-09-30T12:00:01Z");
}
