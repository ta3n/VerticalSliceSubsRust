//! Transactional outbox: a message for the broker is a row in `outbox_messages`, written on the connection (and
//! so in the transaction) of the business change it describes. The API never talks to the broker; the Relay
//! service publishes the rows. Payloads are the shared message contracts serialised as camelCase JSON.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::telemetry;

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

pub async fn enqueue<M: OutboxMessage>(
    connection: &mut PgConnection,
    message: &M,
) -> Result<(), sqlx::Error> {
    let payload = serde_json::to_string(message).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    sqlx::query(
        "INSERT INTO outbox_messages (type, payload, traceparent, occurred_at) \
         VALUES ($1, $2, $3, now() AT TIME ZONE 'UTC')",
    )
    .bind(M::TYPE)
    .bind(payload)
    // The W3C id of the current span, so the Relay continues this request's trace.
    .bind(telemetry::current_traceparent())
    .execute(connection)
    .await?;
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
