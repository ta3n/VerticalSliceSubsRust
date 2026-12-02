use axum::Json as JsonResponse;
use axum::extract::State;

use super::dto::{InvoiceList, InvoiceResponse, RenewalStatusResponse, SettleInvoiceRequest};
use super::model::problems;
use super::store;
use crate::error::AppResult;
use crate::infrastructure::outbox::{self, SubscriptionCanceled};
use crate::modules::subscriptions::model::{SubscriptionStatus, problems as subscription_problems};
use crate::modules::subscriptions::store as subscription_store;
use crate::openapi::ProblemDocument;
use crate::shared::json::Json;
use crate::shared::path::PathId;
use crate::shared::time;
use crate::shared::validation::ValidationErrors;
use crate::state::AppState;
use crate::telemetry;

#[utoipa::path(get, path = "/invoices/{id}", tag = "Invoices",
    params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = InvoiceResponse), (status = 404, body = ProblemDocument)))]
pub async fn get_invoice(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<InvoiceResponse>> {
    let mut connection = state.db.acquire().await?;
    let invoice = store::find(&mut connection, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    Ok(JsonResponse(InvoiceResponse::from(&invoice)))
}

/// Newest first. An unknown subscription is a 404, not an empty list.
#[utoipa::path(get, path = "/subscriptions/{id}/invoices", tag = "Invoices",
    params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = InvoiceList), (status = 404, body = ProblemDocument)))]
pub async fn list_by_subscription(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<InvoiceList>> {
    let mut connection = state.db.acquire().await?;
    if !subscription_store::exists(&mut connection, id).await? {
        return Err(subscription_problems::not_found(id).into());
    }
    let invoices = store::list_by_subscription(&mut connection, id).await?;
    Ok(JsonResponse(InvoiceList {
        items: invoices.iter().map(InvoiceResponse::from).collect(),
    }))
}

/// Row-locks the invoice so two concurrent payments cannot both succeed.
#[utoipa::path(post, path = "/invoices/{id}/pay", tag = "Invoices",
    params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = InvoiceResponse), (status = 404, body = ProblemDocument),
        (status = 409, body = ProblemDocument)))]
pub async fn pay(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<InvoiceResponse>> {
    let mut tx = state.db.begin().await?;
    let mut invoice = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    invoice.pay(time::now_micros())?;
    store::save_payment(&mut tx, &invoice).await?;
    tx.commit().await?;
    Ok(JsonResponse(InvoiceResponse::from(&invoice)))
}

/// Marks the invoice paid by a payment collected in the Payments service. Called by the Relay for the renewal
/// saga, which may deliver the command more than once: the row lock and the stored payment id make a repeat a
/// no-op.
#[utoipa::path(post, path = "/invoices/{id}/settle", tag = "Invoices",
    params(("id" = uuid::Uuid, Path)), request_body = SettleInvoiceRequest,
    responses((status = 200, body = InvoiceResponse), (status = 400, body = ProblemDocument),
        (status = 404, body = ProblemDocument), (status = 409, body = ProblemDocument)))]
pub async fn settle(
    State(state): State<AppState>,
    PathId(id): PathId,
    Json(request): Json<SettleInvoiceRequest>,
) -> AppResult<JsonResponse<InvoiceResponse>> {
    telemetry::record_invoice(id);
    let mut errors = ValidationErrors::default();
    if request.payment_id.is_none() {
        errors.add("paymentId", "must not be null");
    }
    errors.into_result()?;
    let payment_id = request.payment_id.expect("validated");

    let mut tx = state.db.begin().await?;
    let existing = store::find(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    // Serialise cancellation and settlement so a capture arriving after a cancel still starts the refund.
    let subscription = subscription_store::find_for_update(&mut tx, existing.subscription_id)
        .await?
        .ok_or_else(|| subscription_problems::not_found(existing.subscription_id))?;
    let mut invoice = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    let was_open = invoice.status == super::model::InvoiceStatus::Open;
    invoice.settle(payment_id, time::now_micros())?;
    store::save_settlement(&mut tx, &invoice).await?;
    if was_open && state.outbox_enabled && subscription.status == SubscriptionStatus::Canceled {
        let canceled = SubscriptionCanceled {
            subscription_id: subscription.id,
            canceled_on: time::today(),
        };
        outbox::enqueue(&mut tx, &canceled).await?;
    }
    tx.commit().await?;
    Ok(JsonResponse(InvoiceResponse::from(&invoice)))
}

/// Cancels an unpaid invoice: the compensation of a renewal whose payment was declined or timed out. The row
/// lock decides a race with a payment; a repeated void is a no-op.
#[utoipa::path(post, path = "/invoices/{id}/void", tag = "Invoices",
    params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = InvoiceResponse), (status = 404, body = ProblemDocument),
        (status = 409, body = ProblemDocument)))]
pub async fn void(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<InvoiceResponse>> {
    telemetry::record_invoice(id);
    let mut tx = state.db.begin().await?;
    let mut invoice = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    invoice.void()?;
    store::save_void(&mut tx, &invoice).await?;
    tx.commit().await?;
    Ok(JsonResponse(InvoiceResponse::from(&invoice)))
}

/// Billing owns the saga; a 404 until it has consumed the invoice's InvoiceIssued message.
#[utoipa::path(get, path = "/invoices/{id}/renewal", tag = "Invoices",
    params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = RenewalStatusResponse), (status = 404, body = ProblemDocument),
        (status = 503, body = ProblemDocument)))]
pub async fn renewal_status(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<RenewalStatusResponse>> {
    telemetry::record_invoice(id);
    Ok(JsonResponse(state.billing.get_renewal(id).await?.into()))
}
