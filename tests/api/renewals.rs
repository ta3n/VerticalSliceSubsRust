//! POST /subscriptions/{id}/renewals (the saga-collected renewal), its status lookup, and the cancellation
//! message: what the API writes to the outbox, and that it does so in the business transaction or not at all.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use serde_json::{Value, json};
use subscription_management::billing_proto::{RenewalQuoteReply, RenewalReply};
use tonic::Status;
use uuid::Uuid;

use crate::support::*;

async fn start_renewal(app: &TestApp, subscription_id: &str) -> TestResponse {
    app.post(&format!("/subscriptions/{subscription_id}/renewals"))
        .await
}

async fn invoices(app: &TestApp, subscription_id: &str) -> Vec<String> {
    ids(&app
        .get(&format!("/subscriptions/{subscription_id}/invoices"))
        .await
        .json())
}

fn with_trial() -> Value {
    NewSubscription {
        start: "2026-09-05",
        trial: Some("2026-09-12"),
        ..Default::default()
    }
    .json()
}

fn renewal(
    invoice_id: Uuid,
    payment_id: Option<Uuid>,
    state: &str,
    reason: &str,
    updated_at: &str,
) -> RenewalReply {
    RenewalReply {
        invoice_id: invoice_id.to_string(),
        subscription_id: String::new(),
        payment_id: payment_id.map(|p| p.to_string()).unwrap_or_default(),
        state: state.into(),
        failure_reason: reason.into(),
        updated_at: updated_at.into(),
    }
}

#[tokio::test]
async fn starting_a_renewal_invoices_the_quoted_total_and_queues_invoice_issued_for_the_saga() {
    let app = TestApp::new().await;
    let body = NewSubscription {
        price: "12.5",
        start: "2026-09-05",
        trial: Some("2026-09-12"),
        ..Default::default()
    };
    let id = id(&app.create_subscription(&body.json()).await);

    let (traceparent, trace_id) = new_traceparent();
    let before = Utc::now().naive_utc();
    let request = Request::post(format!("/subscriptions/{id}/renewals"))
        .header("traceparent", traceparent)
        .body(Body::empty())
        .unwrap();
    let response = app.send(request).await;
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.text());
    let result = response.json();
    assert_eq!(crate::support::id(&result["subscription"]), id);
    let invoice = &result["invoice"];
    let invoice_id = crate::support::id(invoice);
    assert_eq!(
        response.header("location"),
        Some(format!("/invoices/{invoice_id}/renewal").as_str())
    );
    assert_eq!(invoice["subscriptionId"], id.as_str());
    assert_eq!(
        dec(&invoice["amount"]),
        d("13.75"),
        "the quote's total, not the price"
    );
    assert_eq!(invoice["currency"], "USD");
    assert_eq!(invoice["periodStart"], "2026-09-12");
    assert_eq!(invoice["periodEnd"], "2026-10-12");
    assert_eq!(invoice["statusLabel"], "OPEN");

    // Billing was asked once, for this subscription's price and the period being entered.
    assert_eq!(
        app.billing.quote_calls(),
        [QuoteCall {
            subscription_id: id.clone(),
            price: d("12.5"),
            currency: "USD".into(),
            period_start: "2026-09-12".into(),
            period_end: "2026-10-12".into(),
        }]
    );

    // Exactly one message, describing the stored invoice and carrying the request's trace.
    let messages = outbox_for(&id).await;
    assert_eq!(messages.len(), 1, "{messages:?}");
    let message = &messages[0];
    assert_eq!(message.kind, "InvoiceIssued");
    assert_eq!(message.payload["invoiceId"], invoice_id.as_str());
    assert_eq!(message.payload["subscriptionId"], id.as_str());
    assert_eq!(dec(&message.payload["amount"]), d("13.75"));
    assert_eq!(message.payload["currency"], "USD");
    assert_eq!(message.payload["periodStart"], "2026-09-12");
    assert_eq!(message.payload["periodEnd"], "2026-10-12");
    assert_eq!(message.payload.as_object().unwrap().len(), 6);
    let stored_traceparent = message.traceparent.as_deref().expect("traceparent");
    assert!(
        stored_traceparent.starts_with(&format!("00-{trace_id}-")),
        "{stored_traceparent}"
    );
    assert_eq!(stored_traceparent.len(), 55);
    let skew = chrono::Duration::seconds(5);
    assert!(message.occurred_at >= before - skew && message.occurred_at <= Utc::now().naive_utc() + skew);

    // The invoice is stored as returned, and the period advanced: the next renewal starts where this one ended.
    assert_eq!(
        dec(&app.get(&format!("/invoices/{invoice_id}")).await.json()["amount"]),
        d("13.75")
    );
    let next = start_renewal(&app, &id).await.json()["invoice"].clone();
    assert_eq!(next["periodStart"], "2026-10-12");
    assert_eq!(outbox_for(&id).await.len(), 2);
}

#[tokio::test]
async fn a_renewal_that_fails_to_commit_leaves_no_invoice_no_message_and_the_period_untouched() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&with_trial()).await);
    // A deferred constraint trigger fires at COMMIT: after the period update, the invoice insert and the outbox
    // insert have all run. Only a shared transaction takes all three back.
    execute(
        "CREATE FUNCTION reject_commit() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'commit rejected by test'; END $$",
    )
    .await;
    execute(
        "CREATE CONSTRAINT TRIGGER reject_invoice_commit AFTER INSERT ON invoices \
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_commit()",
    )
    .await;
    let response = start_renewal(&app, &id).await;
    execute("DROP TRIGGER reject_invoice_commit ON invoices").await;
    execute("DROP FUNCTION reject_commit()").await;
    response.problem(StatusCode::INTERNAL_SERVER_ERROR, "internal");

    assert_eq!(
        app.billing.quote_calls().len(),
        1,
        "it got as far as the transaction"
    );
    assert!(invoices(&app, &id).await.is_empty());
    assert!(outbox_for(&id).await.is_empty());
    let retried = start_renewal(&app, &id).await.json()["invoice"].clone();
    assert_eq!(
        retried["periodStart"], "2026-09-12",
        "not advanced by the failed attempt"
    );
    assert_eq!(outbox_for(&id).await.len(), 1);
}

#[tokio::test]
async fn when_billing_cannot_quote_the_renewal_is_a_503_and_nothing_is_written() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&with_trial()).await);
    app.billing
        .set_quote(|_| Err(Status::unavailable("billing is down")));

    start_renewal(&app, &id).await.problem_at(
        StatusCode::SERVICE_UNAVAILABLE,
        "quote-unavailable",
        &format!("/subscriptions/{id}/renewals"),
    );
    assert_eq!(
        app.billing.quote_calls().len(),
        3,
        "UNAVAILABLE is retried: three attempts"
    );
    assert!(invoices(&app, &id).await.is_empty());
    assert!(outbox_for(&id).await.is_empty());
    let renewed = app.post(&format!("/subscriptions/{id}/renew")).await.json()["invoice"].clone();
    assert_eq!(renewed["periodStart"], "2026-09-12", "the period did not advance");
}

#[tokio::test]
async fn a_quote_too_large_for_the_invoice_column_is_a_400_and_queues_nothing() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    app.billing.set_quote(|call| {
        Ok(RenewalQuoteReply {
            net: call.price.to_string(),
            tax: "0".into(),
            total: "12345678901234567890".into(),
            tax_rate: "0".into(),
        })
    });
    start_renewal(&app, &id)
        .await
        .problem(StatusCode::BAD_REQUEST, "value-out-of-range");
    assert!(invoices(&app, &id).await.is_empty());
    assert!(outbox_for(&id).await.is_empty());
}

#[tokio::test]
async fn unknown_paused_and_canceled_subscriptions_are_rejected_without_asking_billing() {
    let app = TestApp::new().await;
    start_renewal(&app, &Uuid::new_v4().to_string())
        .await
        .problem(StatusCode::NOT_FOUND, "subscription-not-found");

    let paused = id(&app.create_subscription(&subscription()).await);
    app.post(&format!("/subscriptions/{paused}/pause")).await;
    let problem = start_renewal(&app, &paused)
        .await
        .problem(StatusCode::CONFLICT, "invalid-subscription-transition");
    assert_eq!(problem["from"], "PAUSED");

    let canceled = id(&app.create_subscription(&subscription()).await);
    app.delete(&format!("/subscriptions/{canceled}")).await;
    start_renewal(&app, &canceled)
        .await
        .problem(StatusCode::CONFLICT, "invalid-subscription-transition");

    assert!(app.billing.quote_calls().is_empty());
    assert!(outbox_for(&paused).await.is_empty());
    assert!(outbox_for(&canceled).await.is_empty());
}

#[tokio::test]
async fn renewal_status_comes_from_billing_and_is_a_404_until_billing_knows_the_invoice() {
    let app = TestApp::new().await;
    let (invoice_id, payment_id) = (Uuid::new_v4(), Uuid::new_v4());
    let path = format!("/invoices/{invoice_id}/renewal");

    let missing = app
        .get(&path)
        .await
        .problem(StatusCode::NOT_FOUND, "renewal-not-found");
    assert_eq!(missing["invoiceId"], invoice_id.to_string());

    app.billing.state().renewals.insert(
        invoice_id.to_string(),
        renewal(
            invoice_id,
            Some(payment_id),
            "Declined",
            "card declined",
            "2026-09-30T12:00:01.0000000Z",
        ),
    );
    let response = app.get(&path).await;
    assert_eq!(response.status, StatusCode::OK);
    let declined = response.json();
    assert_eq!(declined["invoiceId"], invoice_id.to_string());
    assert_eq!(declined["paymentId"], payment_id.to_string());
    assert_eq!(declined["state"], "Declined");
    assert_eq!(declined["failureReason"], "card declined");
    assert_eq!(declined["updatedAt"], "2026-09-30T12:00:01Z");
    assert_eq!(declined.as_object().unwrap().len(), 5);

    app.billing.state().renewals.insert(
        invoice_id.to_string(),
        renewal(invoice_id, Some(payment_id), "AwaitingPayment", "", ""),
    );
    let awaiting = app.get(&path).await.json();
    assert_eq!(awaiting["state"], "AwaitingPayment");
    assert_eq!(awaiting["failureReason"], Value::Null);
}

#[tokio::test]
async fn request_spans_carry_the_subscription_and_invoice_ids_that_the_trace_dashboard_searches_by() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);

    let traced = |method: Method, uri: String, body: Option<Value>| {
        let (traceparent, trace_id) = new_traceparent();
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("traceparent", traceparent);
        let body = match body {
            Some(json) => {
                request = request.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        (request.body(body).unwrap(), trace_id)
    };

    let (request, trace) = traced(Method::POST, format!("/subscriptions/{id}/renewals"), None);
    let started = app.send(request).await;
    let invoice_id = crate::support::id(&started.json()["invoice"]);
    let span = server_span(&trace);
    assert_eq!(attribute(&span, "subscription.id").as_deref(), Some(id.as_str()));
    assert_eq!(
        attribute(&span, "invoice.id").as_deref(),
        Some(invoice_id.as_str()),
        "known after issuing"
    );

    app.billing.state().renewals.insert(
        invoice_id.clone(),
        renewal(
            Uuid::parse_str(&invoice_id).unwrap(),
            None,
            "AwaitingPayment",
            "",
            "",
        ),
    );
    let (request, trace) = traced(Method::GET, format!("/invoices/{invoice_id}/renewal"), None);
    app.send(request).await;
    assert_eq!(
        attribute(&server_span(&trace), "invoice.id").as_deref(),
        Some(invoice_id.as_str())
    );

    let (request, trace) = traced(
        Method::POST,
        format!("/invoices/{invoice_id}/settle"),
        Some(json!({ "paymentId": Uuid::new_v4() })),
    );
    app.send(request).await;
    assert_eq!(
        attribute(&server_span(&trace), "invoice.id").as_deref(),
        Some(invoice_id.as_str())
    );

    let (request, trace) = traced(Method::POST, format!("/invoices/{invoice_id}/void"), None);
    let rejected = app.send(request).await;
    assert_eq!(
        rejected.status,
        StatusCode::CONFLICT,
        "tagged even when the call is refused"
    );
    assert_eq!(
        attribute(&server_span(&trace), "invoice.id").as_deref(),
        Some(invoice_id.as_str())
    );
}

#[tokio::test]
async fn without_a_billing_address_renewals_and_their_status_are_503_and_the_rest_of_the_api_works() {
    // As shipped: no address, outbox off.
    let app = TestApp::with(Options {
        redis: false,
        billing: false,
        ..Default::default()
    })
    .await;
    let id = id(&app.create_subscription(&subscription()).await);
    start_renewal(&app, &id)
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE, "billing-not-configured");
    app.get(&format!("/invoices/{}/renewal", Uuid::new_v4()))
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE, "billing-not-configured");
    assert!(invoices(&app, &id).await.is_empty());
    assert_eq!(
        app.post(&format!("/subscriptions/{id}/renew")).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn with_billing_but_no_outbox_a_renewal_is_a_503_because_nothing_would_collect_it() {
    let app = TestApp::with(Options {
        redis: false,
        env: vec![("Outbox__Enabled", "false".into())],
        ..Default::default()
    })
    .await;
    let id = id(&app.create_subscription(&subscription()).await);
    start_renewal(&app, &id)
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE, "billing-not-configured");
    assert!(app.billing.quote_calls().is_empty());
    assert!(invoices(&app, &id).await.is_empty());
}

#[tokio::test]
async fn canceling_a_subscription_with_a_collected_payment_queues_subscription_canceled_once() {
    let app = TestApp::new().await;
    let id = id(&app.create_subscription(&subscription()).await);
    let invoice_id = crate::support::id(&start_renewal(&app, &id).await.json()["invoice"]);
    app.post_json(
        &format!("/invoices/{invoice_id}/settle"),
        &json!({ "paymentId": Uuid::new_v4() }),
    )
    .await;
    let today = Utc::now().date_naive();

    assert_eq!(
        app.delete(&format!("/subscriptions/{id}")).await.status,
        StatusCode::NO_CONTENT
    );
    // A repeated cancel is rejected, so it must not announce the cancellation again.
    app.delete(&format!("/subscriptions/{id}"))
        .await
        .problem(StatusCode::BAD_REQUEST, "subscription-already-canceled");

    let canceled: Vec<_> = outbox_for(&id)
        .await
        .into_iter()
        .filter(|m| m.kind == "SubscriptionCanceled")
        .collect();
    assert_eq!(canceled.len(), 1, "{canceled:?}");
    let message = &canceled[0];
    assert_eq!(message.payload["subscriptionId"], id.as_str());
    let canceled_on: chrono::NaiveDate = message.payload["canceledOn"].as_str().unwrap().parse().unwrap();
    assert!(
        canceled_on >= today && canceled_on <= Utc::now().date_naive(),
        "UTC date, even across midnight"
    );
    assert_eq!(message.payload.as_object().unwrap().len(), 2);
    assert_eq!(message.traceparent.as_deref().map(str::len), Some(55));
}

#[tokio::test]
async fn canceling_without_a_collected_payment_queues_nothing() {
    let app = TestApp::new().await;
    // No invoice at all; an invoice paid by hand; a saga invoice that was never settled.
    let plain = id(&app.create_subscription(&subscription()).await);
    let (paid_by_hand, manual_invoice) = app.renewed_subscription(&subscription()).await;
    app.post(&format!("/invoices/{}/pay", crate::support::id(&manual_invoice)))
        .await;
    let unsettled = id(&app.create_subscription(&subscription()).await);
    start_renewal(&app, &unsettled).await;

    for id in [&plain, &paid_by_hand, &unsettled] {
        assert_eq!(
            app.delete(&format!("/subscriptions/{id}")).await.status,
            StatusCode::NO_CONTENT
        );
        assert!(
            outbox_for(id)
                .await
                .iter()
                .all(|m| m.kind != "SubscriptionCanceled")
        );
    }
}

#[tokio::test]
async fn with_the_outbox_off_canceling_queues_nothing_even_after_a_collected_payment() {
    // As shipped: outbox off.
    let app = TestApp::with(Options {
        redis: false,
        billing: false,
        ..Default::default()
    })
    .await;
    let (id, invoice) = app.renewed_subscription(&subscription()).await;
    let settled = app
        .post_json(
            &format!("/invoices/{}/settle", crate::support::id(&invoice)),
            &json!({ "paymentId": Uuid::new_v4() }),
        )
        .await;
    assert_eq!(settled.status, StatusCode::OK);
    assert_eq!(
        app.delete(&format!("/subscriptions/{id}")).await.status,
        StatusCode::NO_CONTENT
    );
    assert!(outbox_for(&id).await.is_empty());
}
