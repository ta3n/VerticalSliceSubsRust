use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::model::Invoice;
use crate::infrastructure::billing::RenewalStatus;
use crate::shared::json::RequestBody;
use crate::shared::time;

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceResponse {
    pub id: Uuid,
    pub subscription_id: Uuid,
    pub amount: Decimal,
    pub currency: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    /// 1 = open, 2 = paid, 3 = void
    pub status: i32,
    /// OPEN, PAID or VOID
    pub status_label: &'static str,
    #[serde(serialize_with = "time::utc::serialize")]
    pub issued_at: DateTime<Utc>,
    #[serde(serialize_with = "time::utc::option::serialize")]
    pub paid_at: Option<DateTime<Utc>>,
}

impl From<&Invoice> for InvoiceResponse {
    fn from(i: &Invoice) -> Self {
        Self {
            id: i.id,
            subscription_id: i.subscription_id,
            amount: i.amount,
            currency: i.currency.clone(),
            period_start: i.period_start,
            period_end: i.period_end,
            status: i.status.code(),
            status_label: i.status.as_db(),
            issued_at: i.issued_at,
            paid_at: i.paid_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct InvoiceList {
    pub items: Vec<InvoiceResponse>,
}

/// Request body. Optional so validation reports "missing" instead of failing to bind.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettleInvoiceRequest {
    pub payment_id: Option<Uuid>,
}

impl RequestBody for SettleInvoiceRequest {
    const FIELDS: &'static [&'static str] = &["paymentId"];
}

/// Progress of the saga that collects a renewal invoice, e.g. state AwaitingPayment, Completed or Declined.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenewalStatusResponse {
    pub invoice_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub state: String,
    pub failure_reason: Option<String>,
    #[serde(serialize_with = "time::utc::option::serialize")]
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<RenewalStatus> for RenewalStatusResponse {
    fn from(r: RenewalStatus) -> Self {
        Self {
            invoice_id: r.invoice_id,
            payment_id: r.payment_id,
            state: r.state,
            failure_reason: r.failure_reason,
            updated_at: r.updated_at,
        }
    }
}
