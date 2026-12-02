use axum::Json as JsonResponse;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;

use super::dto::{
    CreateSubscriptionRequest, RenewSubscriptionResult, SearchSubscriptionsRequest,
    SearchSubscriptionsResult, SubscriptionResponse,
};
use super::model::{Subscription, SubscriptionStatus, problems};
use super::{cursor, store};
use crate::error::AppResult;
use crate::infrastructure::billing::problems as billing_problems;
use crate::infrastructure::outbox::{self, InvoiceIssued, SubscriptionCanceled};
use crate::modules::invoices::dto::InvoiceResponse;
use crate::modules::invoices::model::Invoice;
use crate::modules::invoices::store as invoice_store;
use crate::openapi::ProblemDocument;
use crate::shared::json::{Json, OptionalJson};
use crate::shared::path::PathId;
use crate::shared::time;
use crate::state::AppState;
use crate::telemetry;

/// Subscriptions carry no plan or currency: renewals bill in USD.
const CURRENCY: &str = "USD";
pub const DEFAULT_LIMIT: i32 = 20;
pub const MAX_LIMIT: i32 = 100;

#[utoipa::path(post, path = "/subscriptions", tag = "Subscriptions", request_body = CreateSubscriptionRequest,
    responses((status = 201, body = SubscriptionResponse, headers(("Location" = String))),
        (status = 400, body = ProblemDocument), (status = 415, body = ProblemDocument)))]
pub async fn create(
    State(state): State<AppState>,
    Json(request): Json<CreateSubscriptionRequest>,
) -> AppResult<impl IntoResponse> {
    let new = request.validate()?;
    let subscription = Subscription::create(new.service_name, new.price, new.start_date, new.trial_ends_at)?;
    let mut connection = state.db.acquire().await?;
    store::insert(&mut connection, &subscription).await?;
    drop(connection);

    let response = SubscriptionResponse::from(&subscription);
    state.subscription_cache.put_after_commit(response.clone()).await; // warm the cache
    let location = format!("/subscriptions/{}", subscription.id);
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        JsonResponse(response),
    ))
}

/// Served from the cache on a hit; a miss loads from the database and fills it. Not-found is never cached.
#[utoipa::path(get, path = "/subscriptions/{id}", tag = "Subscriptions", params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = SubscriptionResponse), (status = 400, body = ProblemDocument),
        (status = 404, body = ProblemDocument)))]
pub async fn get_subscription(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<SubscriptionResponse>> {
    if let Some(cached) = state.subscription_cache.get(id).await {
        return Ok(JsonResponse(cached));
    }
    let mut connection = state.db.acquire().await?;
    let subscription = store::find(&mut connection, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    drop(connection);
    let response = SubscriptionResponse::from(&subscription);
    state.subscription_cache.put(&response).await;
    Ok(JsonResponse(response))
}

/// Locks the row before checking the status, so overlapping cancellations run one after another: the first
/// succeeds, the rest see "already canceled".
#[utoipa::path(delete, path = "/subscriptions/{id}", tag = "Subscriptions", params(("id" = uuid::Uuid, Path)),
    responses((status = 204), (status = 400, body = ProblemDocument), (status = 404, body = ProblemDocument)))]
pub async fn cancel(State(state): State<AppState>, PathId(id): PathId) -> AppResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    let mut subscription = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    subscription.cancel()?;
    store::save_state(&mut tx, &subscription).await?;
    // Payments refunds what it collected for the unused period; only a subscription with a collected payment
    // has anything to refund, so every other cancellation stays off the broker.
    if state.outbox_enabled && invoice_store::has_collected_payment(&mut tx, id).await? {
        outbox::enqueue(
            &mut tx,
            &SubscriptionCanceled {
                subscription_id: id,
                canceled_on: time::today(),
            },
        )
        .await?;
    }
    tx.commit().await?;
    state.subscription_cache.evict_after_commit(id).await; // the next read reloads
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/subscriptions/{id}/pause", tag = "Subscriptions", params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = SubscriptionResponse), (status = 404, body = ProblemDocument),
        (status = 409, body = ProblemDocument)))]
pub async fn pause(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<SubscriptionResponse>> {
    change_state(state, id, Subscription::pause).await
}

#[utoipa::path(post, path = "/subscriptions/{id}/resume", tag = "Subscriptions", params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = SubscriptionResponse), (status = 404, body = ProblemDocument),
        (status = 409, body = ProblemDocument)))]
pub async fn resume(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<SubscriptionResponse>> {
    change_state(state, id, Subscription::resume).await
}

async fn change_state(
    state: AppState,
    id: uuid::Uuid,
    transition: fn(&mut Subscription) -> AppResult<()>,
) -> AppResult<JsonResponse<SubscriptionResponse>> {
    let mut tx = state.db.begin().await?;
    let mut subscription = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    transition(&mut subscription)?;
    store::save_state(&mut tx, &subscription).await?;
    tx.commit().await?;
    let response = SubscriptionResponse::from(&subscription);
    state.subscription_cache.put_after_commit(response.clone()).await;
    Ok(JsonResponse(response))
}

/// Advances the period and issues the invoice for it (the price in USD) in one transaction.
#[utoipa::path(post, path = "/subscriptions/{id}/renew", tag = "Subscriptions", params(("id" = uuid::Uuid, Path)),
    responses((status = 200, body = RenewSubscriptionResult), (status = 404, body = ProblemDocument),
        (status = 409, body = ProblemDocument)))]
pub async fn renew(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<JsonResponse<RenewSubscriptionResult>> {
    let mut tx = state.db.begin().await?;
    let mut subscription = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    let period = subscription.renew()?;
    let invoice = Invoice::issue(
        subscription.id,
        subscription.price,
        CURRENCY,
        period,
        time::now_micros(),
    );
    store::save_state(&mut tx, &subscription).await?;
    invoice_store::insert(&mut tx, &invoice).await?;
    tx.commit().await?;

    let result = RenewSubscriptionResult {
        subscription: SubscriptionResponse::from(&subscription),
        invoice: InvoiceResponse::from(&invoice),
    };
    state
        .subscription_cache
        .put_after_commit(result.subscription.clone())
        .await;
    Ok(JsonResponse(result))
}

/// Renews like `/renew`, but the invoice is for Billing's quote (price plus tax) and is collected by the renewal
/// saga instead of a manual `/pay`: the InvoiceIssued message that starts the saga is written to the outbox in
/// the same transaction as the invoice. Accepted, not OK: the invoice's progress is at the Location.
#[utoipa::path(post, path = "/subscriptions/{id}/renewals", tag = "Subscriptions", params(("id" = uuid::Uuid, Path)),
    responses((status = 202, body = RenewSubscriptionResult, headers(("Location" = String))),
        (status = 404, body = ProblemDocument), (status = 409, body = ProblemDocument),
        (status = 503, body = ProblemDocument)))]
pub async fn start_renewal(
    State(state): State<AppState>,
    PathId(id): PathId,
) -> AppResult<impl IntoResponse> {
    telemetry::record_subscription(id);
    if !state.outbox_enabled {
        return Err(billing_problems::not_configured().into()); // without a Relay the invoice is never collected
    }

    // Quote before the transaction so no row lock is held across the remote call. The unlocked read may be
    // stale once the row is locked, which is fine: the quote depends only on the price, which never changes.
    let mut connection = state.db.acquire().await?;
    let mut candidate = store::find(&mut connection, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    drop(connection);
    let quoted_period = candidate.renew()?; // on the unlocked copy: rejects a subscription that is not active
    let quote = state
        .billing
        .get_renewal_quote(candidate.id, candidate.price, CURRENCY, quoted_period)
        .await?;

    let mut tx = state.db.begin().await?;
    let mut subscription = store::find_for_update(&mut tx, id)
        .await?
        .ok_or_else(|| problems::not_found(id))?;
    let period = subscription.renew()?;
    let invoice = Invoice::issue(subscription.id, quote.total, CURRENCY, period, time::now_micros());
    store::save_state(&mut tx, &subscription).await?;
    invoice_store::insert(&mut tx, &invoice).await?;
    let issued = InvoiceIssued {
        invoice_id: invoice.id,
        subscription_id: invoice.subscription_id,
        amount: invoice.amount,
        currency: invoice.currency.clone(),
        period_start: invoice.period_start,
        period_end: invoice.period_end,
    };
    outbox::enqueue(&mut tx, &issued).await?;
    tx.commit().await?;
    telemetry::record_invoice(invoice.id);

    let result = RenewSubscriptionResult {
        subscription: SubscriptionResponse::from(&subscription),
        invoice: InvoiceResponse::from(&invoice),
    };
    state
        .subscription_cache
        .put_after_commit(result.subscription.clone())
        .await;
    let location = format!("/invoices/{}/renewal", invoice.id);
    Ok((
        StatusCode::ACCEPTED,
        [(header::LOCATION, location)],
        JsonResponse(result),
    ))
}

/// Keyset pagination, newest start date first. Out-of-range limits fall back to the default.
#[utoipa::path(post, path = "/subscriptions/search", tag = "Subscriptions",
    request_body(content = Option<SearchSubscriptionsRequest>),
    responses((status = 200, body = SearchSubscriptionsResult), (status = 400, body = ProblemDocument)))]
pub async fn search(
    State(state): State<AppState>,
    OptionalJson(request): OptionalJson<SearchSubscriptionsRequest>,
) -> AppResult<JsonResponse<SearchSubscriptionsResult>> {
    let request = request.unwrap_or_default();
    let status = match request.status.as_deref().filter(|s| !s.trim().is_empty()) {
        None => None,
        Some(s) => Some(SubscriptionStatus::parse(s).ok_or_else(|| problems::invalid_status_filter(s))?),
    };
    let after = match request.cursor.as_deref().filter(|c| !c.trim().is_empty()) {
        None => None,
        Some(c) => Some(cursor::decode(c)?),
    };
    let limit = request
        .limit
        .filter(|l| (1..=MAX_LIMIT).contains(l))
        .unwrap_or(DEFAULT_LIMIT) as usize;

    // One extra row tells whether another page exists.
    let mut connection = state.db.acquire().await?;
    let mut rows = store::search(&mut connection, status, after, limit as i64 + 1).await?;
    let next_cursor = (rows.len() > limit).then(|| {
        rows.truncate(limit);
        let last = &rows[limit - 1];
        cursor::encode(last.start_date, last.id)
    });
    Ok(JsonResponse(SearchSubscriptionsResult {
        items: rows.iter().map(SubscriptionResponse::from).collect(),
        next_cursor,
    }))
}
