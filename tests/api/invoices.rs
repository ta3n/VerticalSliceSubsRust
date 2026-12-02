//! POST /invoices/{id}/settle and /void: the endpoints the Relay calls for the renewal saga, so repeats must be
//! harmless.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::*;

async fn new_open_invoice(app: &TestApp) -> String {
    id(&app.renewed_subscription(&subscription()).await.1)
}

async fn settle(app: &TestApp, invoice_id: &str, payment_id: Uuid) -> TestResponse {
    app.post_json(
        &format!("/invoices/{invoice_id}/settle"),
        &json!({ "paymentId": payment_id }),
    )
    .await
}

fn settle_request(invoice_id: &str, payment_id: Uuid) -> axum::http::Request<axum::body::Body> {
    json_request(
        Method::POST,
        &format!("/invoices/{invoice_id}/settle"),
        &json!({ "paymentId": payment_id }),
    )
}

async fn stored_payment_id(invoice_id: &str) -> Option<Uuid> {
    sqlx::query_scalar("SELECT payment_id FROM invoices WHERE id = $1")
        .bind(Uuid::parse_str(invoice_id).unwrap())
        .fetch_one(&mut db().await)
        .await
        .expect("invoice row")
}

#[tokio::test]
async fn a_payment_settled_after_cancellation_still_emits_the_refund_fact_exactly_once() {
    let app = TestApp::new().await;
    let (subscription_id, invoice) = app.renewed_subscription(&subscription()).await;
    let invoice_id = id(&invoice);
    let payment_id = Uuid::new_v4();

    assert_eq!(
        app.delete(&format!("/subscriptions/{subscription_id}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert!(outbox_for(&subscription_id).await.is_empty());
    assert_eq!(settle(&app, &invoice_id, payment_id).await.status, StatusCode::OK);
    assert_eq!(settle(&app, &invoice_id, payment_id).await.status, StatusCode::OK);

    let facts = outbox_for(&subscription_id).await;
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert_eq!(facts[0].kind, "SubscriptionCanceled");
    assert_eq!(facts[0].payload["subscriptionId"], subscription_id.as_str());
    assert_eq!(stored_payment_id(&invoice_id).await, Some(payment_id));
}

#[tokio::test]
async fn cancellation_racing_settlement_always_queues_one_refund_fact() {
    let app = TestApp::new().await;
    let (subscription_id, invoice) = app.renewed_subscription(&subscription()).await;
    let responses = app
        .all(vec![
            settle_request(&id(&invoice), Uuid::new_v4()),
            empty_request(Method::DELETE, &format!("/subscriptions/{subscription_id}")),
        ])
        .await;
    assert_eq!(responses[0].status, StatusCode::OK);
    assert_eq!(responses[1].status, StatusCode::NO_CONTENT);
    let facts = outbox_for(&subscription_id).await;
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert_eq!(facts[0].kind, "SubscriptionCanceled");
}

#[tokio::test]
async fn a_late_settlement_with_outbox_disabled_keeps_the_broker_behavior_off() {
    let app = TestApp::new().await;
    let (subscription_id, invoice) = app.renewed_subscription(&subscription()).await;
    app.delete(&format!("/subscriptions/{subscription_id}")).await;

    let without_outbox = TestApp::alongside(Options {
        redis: false,
        billing: false,
        ..Default::default()
    })
    .await;
    assert_eq!(
        settle(&without_outbox, &id(&invoice), Uuid::new_v4())
            .await
            .status,
        StatusCode::OK
    );
    assert!(outbox_for(&subscription_id).await.is_empty());
}

#[tokio::test]
async fn settle_pays_the_invoice_records_the_payment_and_repeats_for_that_payment_change_nothing() {
    let app = TestApp::new().await;
    let invoice_id = new_open_invoice(&app).await;
    let payment_id = Uuid::new_v4();
    assert_eq!(stored_payment_id(&invoice_id).await, None);

    let response = settle(&app, &invoice_id, payment_id).await;
    assert_eq!(response.status, StatusCode::OK);
    let settled = response.json();
    assert_eq!(id(&settled), invoice_id);
    assert_eq!(settled["status"], 2);
    assert_eq!(settled["statusLabel"], "PAID");
    let paid_at = settled["paidAt"].as_str().unwrap().to_owned();
    assert!(paid_at.ends_with('Z'));
    assert!(
        settled.get("paymentId").is_none(),
        "the public invoice shape is unchanged"
    );
    assert_eq!(stored_payment_id(&invoice_id).await, Some(payment_id));

    tokio::time::sleep(Duration::from_millis(20)).await; // a later clock would show a second write of paid_at
    let repeat = settle(&app, &invoice_id, payment_id).await;
    assert_eq!(repeat.status, StatusCode::OK);
    assert_eq!(repeat.json()["paidAt"], paid_at.as_str());
    assert_eq!(
        app.get(&format!("/invoices/{invoice_id}")).await.json()["paidAt"],
        paid_at.as_str()
    );
}

#[tokio::test]
async fn settling_with_another_payment_or_after_a_manual_payment_is_a_409_and_keeps_the_first_payment() {
    let app = TestApp::new().await;
    let settled_invoice = new_open_invoice(&app).await;
    let first = Uuid::new_v4();
    settle(&app, &settled_invoice, first).await;
    let paid_by_hand = new_open_invoice(&app).await;
    app.post(&format!("/invoices/{paid_by_hand}/pay")).await;

    for invoice_id in [&settled_invoice, &paid_by_hand] {
        let problem = settle(&app, invoice_id, Uuid::new_v4()).await.problem_at(
            StatusCode::CONFLICT,
            "invoice-not-payable",
            &format!("/invoices/{invoice_id}/settle"),
        );
        assert_eq!(problem["invoiceStatus"], "PAID");
    }
    assert_eq!(stored_payment_id(&settled_invoice).await, Some(first));
    assert_eq!(stored_payment_id(&paid_by_hand).await, None);
}

#[tokio::test]
async fn a_settled_invoice_cannot_be_paid_by_hand() {
    let app = TestApp::new().await;
    let invoice_id = new_open_invoice(&app).await;
    settle(&app, &invoice_id, Uuid::new_v4()).await;
    app.post(&format!("/invoices/{invoice_id}/pay"))
        .await
        .problem(StatusCode::CONFLICT, "invoice-not-payable");
}

#[tokio::test]
async fn concurrent_settlements_by_different_payments_succeed_exactly_once() {
    let app = TestApp::new().await;
    let invoice_id = new_open_invoice(&app).await;
    let payments: Vec<Uuid> = (0..8).map(|_| Uuid::new_v4()).collect();
    let responses = app
        .all(payments.iter().map(|p| settle_request(&invoice_id, *p)).collect())
        .await;

    let winners: Vec<usize> = (0..8)
        .filter(|i| responses[*i].status == StatusCode::OK)
        .collect();
    assert_eq!(winners.len(), 1);
    assert_eq!(
        responses
            .iter()
            .filter(|r| r.status == StatusCode::CONFLICT)
            .count(),
        7
    );
    assert_eq!(stored_payment_id(&invoice_id).await, Some(payments[winners[0]]));
}

#[tokio::test]
async fn settle_requires_a_payment_id_and_a_known_invoice() {
    let app = TestApp::new().await;
    let invoice_id = new_open_invoice(&app).await;
    let uri = format!("/invoices/{invoice_id}/settle");

    let missing = app
        .post_json(&uri, &json!({}))
        .await
        .problem(StatusCode::BAD_REQUEST, "validation");
    assert_eq!(missing["errors"]["paymentId"][0], "must not be null");
    app.post(&uri)
        .await
        .problem(StatusCode::BAD_REQUEST, "malformed-request");
    app.post_json(&uri, &json!({ "paymentId": "not-a-guid" }))
        .await
        .problem(StatusCode::BAD_REQUEST, "malformed-request");
    settle(&app, &Uuid::new_v4().to_string(), Uuid::new_v4())
        .await
        .problem(StatusCode::NOT_FOUND, "invoice-not-found");

    // None of the rejected calls touched the invoice.
    assert_eq!(
        app.get(&format!("/invoices/{invoice_id}")).await.json()["statusLabel"],
        "OPEN"
    );
}

#[tokio::test]
async fn void_cancels_an_open_invoice_is_repeatable_and_blocks_later_payment() {
    let app = TestApp::new().await;
    let invoice_id = new_open_invoice(&app).await;
    let response = app.post(&format!("/invoices/{invoice_id}/void")).await;
    assert_eq!(response.status, StatusCode::OK);
    let voided = response.json();
    assert_eq!(voided["status"], 3);
    assert_eq!(voided["statusLabel"], "VOID");
    assert_eq!(voided["paidAt"], Value::Null);

    let repeat = app.post(&format!("/invoices/{invoice_id}/void")).await;
    assert_eq!(repeat.status, StatusCode::OK);
    assert_eq!(repeat.json()["statusLabel"], "VOID");

    for late in [
        app.post(&format!("/invoices/{invoice_id}/pay")).await,
        settle(&app, &invoice_id, Uuid::new_v4()).await,
    ] {
        assert_eq!(
            late.problem(StatusCode::CONFLICT, "invoice-not-payable")["invoiceStatus"],
            "VOID"
        );
    }
    assert_eq!(stored_payment_id(&invoice_id).await, None);
}

#[tokio::test]
async fn a_paid_invoice_cannot_be_voided_and_an_unknown_one_is_a_404() {
    let app = TestApp::new().await;
    let paid_by_hand = new_open_invoice(&app).await;
    app.post(&format!("/invoices/{paid_by_hand}/pay")).await;
    let settled = new_open_invoice(&app).await;
    settle(&app, &settled, Uuid::new_v4()).await;

    for invoice_id in [&paid_by_hand, &settled] {
        let path = format!("/invoices/{invoice_id}/void");
        let problem = app
            .post(&path)
            .await
            .problem_at(StatusCode::CONFLICT, "invoice-not-voidable", &path);
        assert_eq!(problem["invoiceStatus"], "PAID");
        assert_eq!(problem["invoiceId"], invoice_id.as_str());
        assert_eq!(
            app.get(&format!("/invoices/{invoice_id}")).await.json()["statusLabel"],
            "PAID"
        );
    }
    app.post(&format!("/invoices/{}/void", Uuid::new_v4()))
        .await
        .problem(StatusCode::NOT_FOUND, "invoice-not-found");
}

#[tokio::test]
async fn a_void_racing_a_settlement_leaves_the_invoice_consistently_paid_or_void() {
    let app = TestApp::new().await;
    let invoice_id = new_open_invoice(&app).await;
    let payment_id = Uuid::new_v4();
    let mut requests: Vec<_> = (0..4).map(|_| settle_request(&invoice_id, payment_id)).collect();
    requests.extend((0..4).map(|_| empty_request(Method::POST, &format!("/invoices/{invoice_id}/void"))));
    let responses = app.all(requests).await;

    let distinct = |slice: &[TestResponse]| {
        let mut statuses: Vec<_> = slice.iter().map(|r| r.status).collect();
        statuses.dedup();
        statuses
    };
    let (settled, voided) = (distinct(&responses[..4]), distinct(&responses[4..]));
    // Whichever took the row lock first wins for good: all of one kind succeed, all of the other conflict.
    let fetched = app.get(&format!("/invoices/{invoice_id}")).await.json();
    if fetched["statusLabel"] == "PAID" {
        assert_eq!(settled, [StatusCode::OK]);
        assert_eq!(voided, [StatusCode::CONFLICT]);
        assert_eq!(stored_payment_id(&invoice_id).await, Some(payment_id));
    } else {
        assert_eq!(fetched["statusLabel"], "VOID");
        assert_eq!(settled, [StatusCode::CONFLICT]);
        assert_eq!(voided, [StatusCode::OK]);
        assert_eq!(stored_payment_id(&invoice_id).await, None);
    }
}
