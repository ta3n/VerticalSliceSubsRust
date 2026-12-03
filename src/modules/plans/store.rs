//! Persistence of the plan catalog through the SeaORM entity.

use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, TryInsertResult,
};

use super::entity::{self, ActiveModel, Column, Entity};
use super::model::{Plan, PlanInterval};
use crate::error::{AppError, AppResult};

/// Inserts the plan; false when the code already exists. ON CONFLICT makes the check atomic.
pub async fn try_insert(db: &impl ConnectionTrait, p: &Plan) -> AppResult<bool> {
    let row = ActiveModel {
        code: Set(p.code.clone()),
        name: Set(p.name.clone()),
        amount: Set(p.amount),
        currency: Set(p.currency.clone()),
        billing_interval: Set(p.interval.as_db().to_owned()),
        trial_days: Set(p.trial_days),
        active: Set(p.active),
    };
    let result = Entity::insert(row)
        .on_conflict_do_nothing_on([Column::Code])
        .exec_without_returning(db)
        .await?;
    Ok(matches!(result, TryInsertResult::Inserted(1)))
}

/// Only an active plan is a valid catalog entry.
pub async fn find_active(db: &impl ConnectionTrait, code: &str) -> AppResult<Option<Plan>> {
    Entity::find_by_id(code)
        .filter(Column::Active.eq(true))
        .one(db)
        .await?
        .map(Plan::try_from)
        .transpose()
}

pub async fn list_active(db: &impl ConnectionTrait) -> AppResult<Vec<Plan>> {
    Entity::find()
        .filter(Column::Active.eq(true))
        .order_by_asc(Column::Code)
        .all(db)
        .await?
        .into_iter()
        .map(Plan::try_from)
        .collect()
}

impl TryFrom<entity::Model> for Plan {
    type Error = AppError;

    fn try_from(row: entity::Model) -> AppResult<Self> {
        Ok(Self {
            interval: PlanInterval::parse(&row.billing_interval)
                .ok_or_else(|| AppError::internal("Unknown plan interval in database."))?,
            code: row.code,
            name: row.name,
            amount: row.amount,
            currency: row.currency,
            trial_days: row.trial_days,
            active: row.active,
        })
    }
}
