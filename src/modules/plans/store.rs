use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use super::model::{Plan, PlanInterval};
use crate::error::{AppError, AppResult};

/// The column list as a literal, so queries stay `&'static str` (sqlx rejects runtime-built SQL).
macro_rules! columns {
    () => {
        "code, name, amount, currency, billing_interval, trial_days, active"
    };
}

/// Inserts the plan; false when the code already exists. ON CONFLICT makes the check atomic.
pub async fn try_insert(connection: &mut PgConnection, p: &Plan) -> AppResult<bool> {
    let result = sqlx::query(concat!(
        "INSERT INTO plans (",
        columns!(),
        ") VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (code) DO NOTHING"
    ))
    .bind(&p.code)
    .bind(&p.name)
    .bind(p.amount)
    .bind(&p.currency)
    .bind(p.interval.as_db())
    .bind(p.trial_days)
    .bind(p.active)
    .execute(connection)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Only an active plan is a valid catalog entry.
pub async fn find_active(connection: &mut PgConnection, code: &str) -> AppResult<Option<Plan>> {
    let row = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM plans WHERE code = $1 AND active"
    ))
    .bind(code)
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(map).transpose()
}

pub async fn list_active(connection: &mut PgConnection) -> AppResult<Vec<Plan>> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM plans WHERE active ORDER BY code"
    ))
    .fetch_all(connection)
    .await?;
    rows.iter().map(map).collect()
}

fn map(row: &PgRow) -> AppResult<Plan> {
    let interval: String = row.try_get("billing_interval")?;
    Ok(Plan {
        code: row.try_get("code")?,
        name: row.try_get("name")?,
        amount: row.try_get("amount")?,
        currency: row.try_get("currency")?,
        interval: PlanInterval::parse(&interval)
            .ok_or_else(|| AppError::internal("Unknown plan interval in database."))?,
        trial_days: row.try_get("trial_days")?,
        active: row.try_get("active")?,
    })
}
