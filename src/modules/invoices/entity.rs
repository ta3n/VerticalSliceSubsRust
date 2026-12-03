//! SeaORM entity for the `invoices` table. Timestamps are UTC values in `timestamp without time zone` columns,
//! hence `DateTime` (naive) here and `DateTime<Utc>` in [`super::model::Invoice`].

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "invoices")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub subscription_id: Uuid,
    pub amount: Decimal,
    pub currency: String,
    pub period_start: Date,
    pub period_end: Date,
    pub status: String,
    pub issued_at: DateTime,
    pub paid_at: Option<DateTime>,
    pub payment_id: Option<Uuid>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
