//! SeaORM entity for the `subscriptions` table: the stored shape, one field per column. The rules live in
//! [`super::model::Subscription`]; the store converts between the two.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "subscriptions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub service_name: String,
    /// NUMERIC(57,28): read through `trim_scale` (see the store).
    pub price: Decimal,
    pub start_date: Date,
    pub trial_ends_at: Option<Date>,
    pub status: String,
    pub current_period_start: Date,
    pub current_period_end: Date,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
