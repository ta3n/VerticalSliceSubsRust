//! All SQL for the `subscriptions` table. Explicit column lists; every value is a bound parameter.

use chrono::NaiveDate;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Postgres, QueryBuilder, Row};
use uuid::Uuid;

use super::model::{Subscription, SubscriptionStatus};
use crate::error::AppResult;

// trim_scale: NUMERIC(57,28) stores 28 decimals, which a 96-bit decimal cannot hold for large integers.
macro_rules! columns {
    () => {
        "id, service_name, trim_scale(price) AS price, start_date, trial_ends_at, status, \
         current_period_start, current_period_end"
    };
}

pub async fn insert(connection: &mut PgConnection, s: &Subscription) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO subscriptions (id, service_name, price, start_date, trial_ends_at, status, \
         current_period_start, current_period_end) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(s.id)
    .bind(&s.service_name)
    .bind(s.price)
    .bind(s.start_date)
    .bind(s.trial_ends_at)
    .bind(s.status.as_db())
    .bind(s.current_period_start)
    .bind(s.current_period_end)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn find(connection: &mut PgConnection, id: Uuid) -> AppResult<Option<Subscription>> {
    find_core(connection, id, false).await
}

/// Row-locks the subscription (`FOR UPDATE`) so concurrent state changes serialise. Requires a transaction.
pub async fn find_for_update(connection: &mut PgConnection, id: Uuid) -> AppResult<Option<Subscription>> {
    find_core(connection, id, true).await
}

async fn find_core(
    connection: &mut PgConnection,
    id: Uuid,
    for_update: bool,
) -> AppResult<Option<Subscription>> {
    let sql = if for_update {
        concat!(
            "SELECT ",
            columns!(),
            " FROM subscriptions WHERE id = $1 FOR UPDATE"
        )
    } else {
        concat!("SELECT ", columns!(), " FROM subscriptions WHERE id = $1")
    };
    let row = sqlx::query(sql).bind(id).fetch_optional(connection).await?;
    row.as_ref().map(map).transpose()
}

pub async fn exists(connection: &mut PgConnection, id: Uuid) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM subscriptions WHERE id = $1)")
            .bind(id)
            .fetch_one(connection)
            .await?,
    )
}

pub async fn save_state(connection: &mut PgConnection, s: &Subscription) -> AppResult<()> {
    sqlx::query(
        "UPDATE subscriptions SET status = $2, current_period_start = $3, current_period_end = $4 WHERE id = $1",
    )
    .bind(s.id)
    .bind(s.status.as_db())
    .bind(s.current_period_start)
    .bind(s.current_period_end)
    .execute(connection)
    .await?;
    Ok(())
}

/// Keyset page ordered by (start_date, id) descending; fetches `limit` rows (callers ask for one extra).
pub async fn search(
    connection: &mut PgConnection,
    status: Option<SubscriptionStatus>,
    after: Option<(NaiveDate, Uuid)>,
    limit: i64,
) -> AppResult<Vec<Subscription>> {
    // The optional filters are fixed SQL fragments; every value is a bound parameter.
    let mut query = QueryBuilder::<Postgres>::new(concat!("SELECT ", columns!(), " FROM subscriptions"));
    let mut separator = " WHERE ";
    if let Some(status) = status {
        query.push(separator).push("status = ").push_bind(status.as_db());
        separator = " AND ";
    }
    if let Some((date, id)) = after {
        query
            .push(separator)
            .push("(start_date < ")
            .push_bind(date)
            .push(" OR (start_date = ")
            .push_bind(date)
            .push(" AND id < ")
            .push_bind(id)
            .push("))");
    }
    query
        .push(" ORDER BY start_date DESC, id DESC LIMIT ")
        .push_bind(limit);
    let rows = query.build().fetch_all(connection).await?;
    rows.iter().map(map).collect()
}

fn map(row: &PgRow) -> AppResult<Subscription> {
    Ok(Subscription {
        id: row.try_get("id")?,
        service_name: row.try_get("service_name")?,
        price: row.try_get("price")?,
        start_date: row.try_get("start_date")?,
        trial_ends_at: row.try_get("trial_ends_at")?,
        status: SubscriptionStatus::from_db(row.try_get("status")?)?,
        current_period_start: row.try_get("current_period_start")?,
        current_period_end: row.try_get("current_period_end")?,
    })
}
