//! Persistence of subscriptions through the SeaORM entity. Functions take any connection, so they run on the
//! pool or inside a transaction alike.

use chrono::NaiveDate;
use sea_orm::sea_query::{Expr, Func};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Select, SelectExt,
};
use uuid::Uuid;

use super::entity::{self, ActiveModel, Column, Entity};
use super::model::{Subscription, SubscriptionStatus};
use crate::error::AppResult;

/// Every column, with the price read through `trim_scale`: NUMERIC(57,28) stores 28 decimals, which a 96-bit
/// decimal cannot hold for large integers.
fn select() -> Select<Entity> {
    Entity::find()
        .select_only()
        .columns([
            Column::Id,
            Column::ServiceName,
            Column::StartDate,
            Column::TrialEndsAt,
            Column::Status,
            Column::CurrentPeriodStart,
            Column::CurrentPeriodEnd,
        ])
        .expr_as(Func::cust("trim_scale").arg(Expr::col(Column::Price)), "price")
}

pub async fn insert(db: &impl ConnectionTrait, s: &Subscription) -> AppResult<()> {
    let row = ActiveModel {
        id: Set(s.id),
        service_name: Set(s.service_name.clone()),
        price: Set(s.price),
        start_date: Set(s.start_date),
        trial_ends_at: Set(s.trial_ends_at),
        status: Set(s.status.as_db().to_owned()),
        current_period_start: Set(s.current_period_start),
        current_period_end: Set(s.current_period_end),
    };
    Entity::insert(row).exec_without_returning(db).await?;
    Ok(())
}

pub async fn find(db: &impl ConnectionTrait, id: Uuid) -> AppResult<Option<Subscription>> {
    select()
        .filter(Column::Id.eq(id))
        .one(db)
        .await?
        .map(Subscription::try_from)
        .transpose()
}

/// Row-locks the subscription (`FOR UPDATE`) so concurrent state changes serialise. Requires a transaction.
pub async fn find_for_update(db: &impl ConnectionTrait, id: Uuid) -> AppResult<Option<Subscription>> {
    select()
        .filter(Column::Id.eq(id))
        .lock_exclusive()
        .one(db)
        .await?
        .map(Subscription::try_from)
        .transpose()
}

pub async fn exists(db: &impl ConnectionTrait, id: Uuid) -> AppResult<bool> {
    Ok(Entity::find_by_id(id).exists(db).await?)
}

/// Writes the state the transitions change: status and current period.
pub async fn save_state(db: &impl ConnectionTrait, s: &Subscription) -> AppResult<()> {
    Entity::update_many()
        .set(ActiveModel {
            status: Set(s.status.as_db().to_owned()),
            current_period_start: Set(s.current_period_start),
            current_period_end: Set(s.current_period_end),
            ..Default::default()
        })
        .filter(Column::Id.eq(s.id))
        .exec(db)
        .await?;
    Ok(())
}

/// Keyset page ordered by (start_date, id) descending; fetches `limit` rows (callers ask for one extra).
pub async fn search(
    db: &impl ConnectionTrait,
    status: Option<SubscriptionStatus>,
    after: Option<(NaiveDate, Uuid)>,
    limit: u64,
) -> AppResult<Vec<Subscription>> {
    let mut query = select();
    if let Some(status) = status {
        query = query.filter(Column::Status.eq(status.as_db()));
    }
    if let Some((date, id)) = after {
        query = query.filter(
            Condition::any().add(Column::StartDate.lt(date)).add(
                Condition::all()
                    .add(Column::StartDate.eq(date))
                    .add(Column::Id.lt(id)),
            ),
        );
    }
    query
        .order_by_desc(Column::StartDate)
        .order_by_desc(Column::Id)
        .limit(limit)
        .all(db)
        .await?
        .into_iter()
        .map(Subscription::try_from)
        .collect()
}

impl TryFrom<entity::Model> for Subscription {
    type Error = crate::error::AppError;

    fn try_from(row: entity::Model) -> AppResult<Self> {
        Ok(Self {
            id: row.id,
            service_name: row.service_name,
            price: row.price,
            start_date: row.start_date,
            trial_ends_at: row.trial_ends_at,
            status: SubscriptionStatus::from_db(&row.status)?,
            current_period_start: row.current_period_start,
            current_period_end: row.current_period_end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{DbBackend, QueryTrait};

    #[test]
    fn locked_reads_trim_the_price_scale_and_lock_the_row() {
        let sql = select()
            .filter(Column::Id.eq(Uuid::nil()))
            .lock_exclusive()
            .build(DbBackend::Postgres)
            .to_string();
        assert!(sql.contains(r#"trim_scale("price") AS "price""#), "{sql}");
        assert!(sql.ends_with("FOR UPDATE"), "{sql}");
    }
}
