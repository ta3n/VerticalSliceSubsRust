//! Transactional outbox: a message for the broker is a row in `outbox_messages`, written on the connection (and
//! so in the transaction) of the business change it describes. The API never talks to the broker; the Relay
//! service publishes the rows. Payloads are the shared message contracts serialised as camelCase JSON.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sea_orm::{ActiveValue::Set, ConnectionTrait, EntityTrait};
use serde::Serialize;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::shared::time;
use crate::telemetry;

/// SeaORM entity for `outbox_messages`; `id` is an identity column the database assigns.
pub mod entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "outbox_messages")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(column_name = "type")]
        pub message_type: String,
        pub payload: String,
        pub traceparent: Option<String>,
        pub occurred_at: DateTime,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// API outbox → Relay → broker → Billing: starts the renewal saga.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceIssued {
    pub invoice_id: Uuid,
    pub subscription_id: Uuid,
    pub amount: Decimal,
    pub currency: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
}

/// API outbox → Relay → broker → Payments: refund what was collected for the unused period.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionCanceled {
    pub subscription_id: Uuid,
    pub canceled_on: NaiveDate,
}

pub trait OutboxMessage: Serialize {
    /// The value of `outbox_messages.type` (the contract's type name).
    const TYPE: &'static str;
}

impl OutboxMessage for InvoiceIssued {
    const TYPE: &'static str = "InvoiceIssued";
}

impl OutboxMessage for SubscriptionCanceled {
    const TYPE: &'static str = "SubscriptionCanceled";
}

pub async fn enqueue<M: OutboxMessage>(db: &impl ConnectionTrait, message: &M) -> AppResult<()> {
    let payload = serde_json::to_string(message)
        .map_err(|e| AppError::internal(format!("Serialising {}: {e}", M::TYPE)))?;
    let row = entity::ActiveModel {
        message_type: Set(M::TYPE.to_owned()),
        payload: Set(payload),
        // The W3C id of the current span, so the Relay continues this request's trace.
        traceparent: Set(telemetry::current_traceparent()),
        occurred_at: Set(time::now_micros().naive_utc()),
        ..Default::default()
    };
    entity::Entity::insert(row).exec_without_returning(db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn payloads_use_the_contract_names() {
        let id = Uuid::nil();
        let issued = InvoiceIssued {
            invoice_id: id,
            subscription_id: id,
            amount: Decimal::from_str("12.1000").unwrap(),
            currency: "USD".into(),
            period_start: "2026-01-01".parse().unwrap(),
            period_end: "2026-02-01".parse().unwrap(),
        };
        assert_eq!(
            serde_json::to_string(&issued).unwrap(),
            r#"{"invoiceId":"00000000-0000-0000-0000-000000000000","subscriptionId":"00000000-0000-0000-0000-000000000000","amount":12.1000,"currency":"USD","periodStart":"2026-01-01","periodEnd":"2026-02-01"}"#
        );
        let canceled = SubscriptionCanceled {
            subscription_id: id,
            canceled_on: "2026-03-04".parse().unwrap(),
        };
        assert_eq!(
            serde_json::to_string(&canceled).unwrap(),
            r#"{"subscriptionId":"00000000-0000-0000-0000-000000000000","canceledOn":"2026-03-04"}"#
        );
        assert_eq!(
            (InvoiceIssued::TYPE, SubscriptionCanceled::TYPE),
            ("InvoiceIssued", "SubscriptionCanceled")
        );
    }
}
