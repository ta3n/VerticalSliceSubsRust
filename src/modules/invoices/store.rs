//! Persistence of invoices through the SeaORM entity. Timestamps are UTC values in `timestamp without time zone`
//! columns.

use chrono::{DateTime, NaiveDateTime, Utc};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    SelectExt,
};
use uuid::Uuid;

use super::entity::{self, ActiveModel, Column, Entity};
use super::model::{Invoice, InvoiceStatus};
use crate::error::AppResult;

fn stored(value: DateTime<Utc>) -> NaiveDateTime {
    value.naive_utc()
}

pub async fn insert(db: &impl ConnectionTrait, i: &Invoice) -> AppResult<()> {
    let row = ActiveModel {
        id: Set(i.id),
        subscription_id: Set(i.subscription_id),
        amount: Set(i.amount),
        currency: Set(i.currency.clone()),
        period_start: Set(i.period_start),
        period_end: Set(i.period_end),
        status: Set(i.status.as_db().to_owned()),
        issued_at: Set(stored(i.issued_at)),
        paid_at: Set(i.paid_at.map(stored)),
        payment_id: Set(i.payment_id),
    };
    Entity::insert(row).exec_without_returning(db).await?;
    Ok(())
}

pub async fn find(db: &impl ConnectionTrait, id: Uuid) -> AppResult<Option<Invoice>> {
    Entity::find_by_id(id)
        .one(db)
        .await?
        .map(Invoice::try_from)
        .transpose()
}

/// Row-locks the invoice (`FOR UPDATE`). Requires a transaction.
pub async fn find_for_update(db: &impl ConnectionTrait, id: Uuid) -> AppResult<Option<Invoice>> {
    Entity::find_by_id(id)
        .lock_exclusive()
        .one(db)
        .await?
        .map(Invoice::try_from)
        .transpose()
}

/// Writes what a payment changes: status, payment time and the collected payment (if any).
pub async fn save_payment(db: &impl ConnectionTrait, i: &Invoice) -> AppResult<()> {
    update(
        db,
        i.id,
        ActiveModel {
            status: Set(i.status.as_db().to_owned()),
            paid_at: Set(i.paid_at.map(stored)),
            payment_id: Set(i.payment_id),
            ..Default::default()
        },
    )
    .await
}

pub async fn save_void(db: &impl ConnectionTrait, i: &Invoice) -> AppResult<()> {
    update(
        db,
        i.id,
        ActiveModel {
            status: Set(i.status.as_db().to_owned()),
            ..Default::default()
        },
    )
    .await
}

async fn update(db: &impl ConnectionTrait, id: Uuid, changes: ActiveModel) -> AppResult<()> {
    Entity::update_many()
        .set(changes)
        .filter(Column::Id.eq(id))
        .exec(db)
        .await?;
    Ok(())
}

/// True when a payment was collected for any invoice of the subscription (settled, not paid by hand).
pub async fn has_collected_payment(db: &impl ConnectionTrait, subscription_id: Uuid) -> AppResult<bool> {
    Ok(Entity::find()
        .filter(Column::SubscriptionId.eq(subscription_id))
        .filter(Column::PaymentId.is_not_null())
        .exists(db)
        .await?)
}

/// Newest first.
pub async fn list_by_subscription(
    db: &impl ConnectionTrait,
    subscription_id: Uuid,
) -> AppResult<Vec<Invoice>> {
    Entity::find()
        .filter(Column::SubscriptionId.eq(subscription_id))
        .order_by_desc(Column::IssuedAt)
        .order_by_desc(Column::Id)
        .all(db)
        .await?
        .into_iter()
        .map(Invoice::try_from)
        .collect()
}

impl TryFrom<entity::Model> for Invoice {
    type Error = crate::error::AppError;

    fn try_from(row: entity::Model) -> AppResult<Self> {
        Ok(Self {
            id: row.id,
            subscription_id: row.subscription_id,
            amount: row.amount,
            currency: row.currency,
            period_start: row.period_start,
            period_end: row.period_end,
            status: InvoiceStatus::from_db(&row.status)?,
            issued_at: row.issued_at.and_utc(),
            paid_at: row.paid_at.map(|t| t.and_utc()),
            payment_id: row.payment_id,
        })
    }
}
