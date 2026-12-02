//! All SQL for the `invoices` table. Timestamps are UTC values in `timestamp without time zone` columns.

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use super::model::{Invoice, InvoiceStatus};
use crate::error::AppResult;

/// The column list as a literal, so queries stay `&'static str` (sqlx rejects runtime-built SQL).
macro_rules! columns {
    () => {
        "id, subscription_id, amount, currency, period_start, period_end, status, issued_at, paid_at, payment_id"
    };
}

fn stored(value: DateTime<Utc>) -> NaiveDateTime {
    value.naive_utc()
}

pub async fn insert(connection: &mut PgConnection, i: &Invoice) -> AppResult<()> {
    sqlx::query(concat!(
        "INSERT INTO invoices (",
        columns!(),
        ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
    ))
    .bind(i.id)
    .bind(i.subscription_id)
    .bind(i.amount)
    .bind(&i.currency)
    .bind(i.period_start)
    .bind(i.period_end)
    .bind(i.status.as_db())
    .bind(stored(i.issued_at))
    .bind(i.paid_at.map(stored))
    .bind(i.payment_id)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn find(connection: &mut PgConnection, id: Uuid) -> AppResult<Option<Invoice>> {
    find_core(connection, id, false).await
}

pub async fn find_for_update(connection: &mut PgConnection, id: Uuid) -> AppResult<Option<Invoice>> {
    find_core(connection, id, true).await
}

async fn find_core(connection: &mut PgConnection, id: Uuid, for_update: bool) -> AppResult<Option<Invoice>> {
    let sql = if for_update {
        concat!("SELECT ", columns!(), " FROM invoices WHERE id = $1 FOR UPDATE")
    } else {
        concat!("SELECT ", columns!(), " FROM invoices WHERE id = $1")
    };
    let row = sqlx::query(sql).bind(id).fetch_optional(connection).await?;
    row.as_ref().map(map).transpose()
}

pub async fn save_payment(connection: &mut PgConnection, i: &Invoice) -> AppResult<()> {
    sqlx::query("UPDATE invoices SET status = $2, paid_at = $3 WHERE id = $1")
        .bind(i.id)
        .bind(i.status.as_db())
        .bind(i.paid_at.map(stored))
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn save_settlement(connection: &mut PgConnection, i: &Invoice) -> AppResult<()> {
    sqlx::query("UPDATE invoices SET status = $2, paid_at = $3, payment_id = $4 WHERE id = $1")
        .bind(i.id)
        .bind(i.status.as_db())
        .bind(i.paid_at.map(stored))
        .bind(i.payment_id)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn save_void(connection: &mut PgConnection, i: &Invoice) -> AppResult<()> {
    sqlx::query("UPDATE invoices SET status = $2 WHERE id = $1")
        .bind(i.id)
        .bind(i.status.as_db())
        .execute(connection)
        .await?;
    Ok(())
}

/// True when a payment was collected for any invoice of the subscription (settled, not paid by hand).
pub async fn has_collected_payment(connection: &mut PgConnection, subscription_id: Uuid) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM invoices WHERE subscription_id = $1 AND payment_id IS NOT NULL)",
    )
    .bind(subscription_id)
    .fetch_one(connection)
    .await?)
}

/// Newest first.
pub async fn list_by_subscription(
    connection: &mut PgConnection,
    subscription_id: Uuid,
) -> AppResult<Vec<Invoice>> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM invoices WHERE subscription_id = $1 ORDER BY issued_at DESC, id DESC"
    ))
    .bind(subscription_id)
    .fetch_all(connection)
    .await?;
    rows.iter().map(map).collect()
}

fn map(row: &PgRow) -> AppResult<Invoice> {
    Ok(Invoice {
        id: row.try_get("id")?,
        subscription_id: row.try_get("subscription_id")?,
        amount: row.try_get("amount")?,
        currency: row.try_get("currency")?,
        period_start: row.try_get("period_start")?,
        period_end: row.try_get("period_end")?,
        status: InvoiceStatus::from_db(row.try_get("status")?)?,
        issued_at: row.try_get::<NaiveDateTime, _>("issued_at")?.and_utc(),
        paid_at: row
            .try_get::<Option<NaiveDateTime>, _>("paid_at")?
            .map(|t| t.and_utc()),
        payment_id: row.try_get("payment_id")?,
    })
}
