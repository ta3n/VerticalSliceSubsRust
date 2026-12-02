use axum::http::StatusCode;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::error::{AppError, AppResult, Problem};
use crate::modules::subscriptions::model::BilledPeriod;
use crate::shared::money::round4;

/// Numeric values are the wire contract (Open = 1, Paid = 2, Void = 3); the database stores the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvoiceStatus {
    Open = 1,
    Paid = 2,
    Void = 3,
}

impl InvoiceStatus {
    pub fn code(self) -> i32 {
        self as i32
    }

    pub fn as_db(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Paid => "PAID",
            Self::Void => "VOID",
        }
    }

    pub fn from_db(value: &str) -> AppResult<Self> {
        match value {
            "OPEN" => Ok(Self::Open),
            "PAID" => Ok(Self::Paid),
            "VOID" => Ok(Self::Void),
            _ => Err(AppError::internal(format!(
                "Unknown invoice status '{value}' in database."
            ))),
        }
    }
}

/// Billing document issued when a subscription renews a paid period.
#[derive(Debug, Clone, PartialEq)]
pub struct Invoice {
    pub id: Uuid,
    pub subscription_id: Uuid,
    pub amount: Decimal,
    pub currency: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub status: InvoiceStatus,
    pub issued_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
    /// The payment that settled the invoice (set by settle only); not part of the public response.
    pub payment_id: Option<Uuid>,
}

impl Invoice {
    /// `now` must already be at microsecond precision (see `shared::time::now_micros`).
    pub fn issue(
        subscription_id: Uuid,
        amount: Decimal,
        currency: &str,
        period: BilledPeriod,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            subscription_id,
            // Match NUMERIC(20,4) so the response equals what is stored.
            amount: round4(amount),
            currency: currency.to_owned(),
            period_start: period.start,
            period_end: period.end,
            status: InvoiceStatus::Open,
            issued_at: now,
            paid_at: None,
            payment_id: None,
        }
    }

    /// A paid or void invoice cannot be paid again.
    pub fn pay(&mut self, now: DateTime<Utc>) -> AppResult<()> {
        if self.status != InvoiceStatus::Open {
            return Err(problems::not_payable(self.id, self.status).into());
        }
        self.status = InvoiceStatus::Paid;
        self.paid_at = Some(now);
        Ok(())
    }

    /// Marks the invoice paid by a collected payment. Repeating the call with the same payment changes nothing,
    /// so a redelivered settle command is harmless; any other paid or void invoice is a conflict.
    pub fn settle(&mut self, payment_id: Uuid, now: DateTime<Utc>) -> AppResult<()> {
        if self.status == InvoiceStatus::Paid && self.payment_id == Some(payment_id) {
            return Ok(());
        }
        if self.status != InvoiceStatus::Open {
            return Err(problems::not_payable(self.id, self.status).into());
        }
        self.status = InvoiceStatus::Paid;
        self.paid_at = Some(now);
        self.payment_id = Some(payment_id);
        Ok(())
    }

    /// Cancels an unpaid invoice. Voiding a void invoice changes nothing; a paid invoice cannot be voided.
    pub fn void(&mut self) -> AppResult<()> {
        if self.status == InvoiceStatus::Paid {
            return Err(problems::not_voidable(self.id, self.status).into());
        }
        self.status = InvoiceStatus::Void;
        Ok(())
    }
}

pub mod problems {
    use super::*;

    pub fn not_found(id: Uuid) -> Problem {
        Problem::new(
            StatusCode::NOT_FOUND,
            "invoice-not-found",
            "Invoice not found",
            format!("Invoice {id} was not found."),
        )
        .with("invoiceId", id)
    }

    pub fn not_payable(id: Uuid, status: InvoiceStatus) -> Problem {
        Problem::new(
            StatusCode::CONFLICT,
            "invoice-not-payable",
            "Invoice is not payable",
            format!("Invoice {id} is {}.", status.as_db()),
        )
        .with("invoiceId", id)
        .with("invoiceStatus", status.as_db())
    }

    pub fn not_voidable(id: Uuid, status: InvoiceStatus) -> Problem {
        Problem::new(
            StatusCode::CONFLICT,
            "invoice-not-voidable",
            "Invoice is not voidable",
            format!("Invoice {id} is {}.", status.as_db()),
        )
        .with("invoiceId", id)
        .with("invoiceStatus", status.as_db())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn invoice() -> Invoice {
        let day = |d| NaiveDate::from_ymd_opt(2026, 1, d).unwrap();
        let period = BilledPeriod {
            start: day(1),
            end: day(31),
        };
        Invoice::issue(
            Uuid::new_v4(),
            Decimal::from_str("10.00005").unwrap(),
            "USD",
            period,
            Utc::now(),
        )
    }

    fn slug(result: AppResult<()>) -> String {
        result.unwrap_err().into_problem().slug.into_owned()
    }

    #[test]
    fn issue_rounds_the_amount_and_opens_the_invoice() {
        let i = invoice();
        assert_eq!(i.amount.to_string(), "10.0001");
        assert_eq!(
            (i.status, i.paid_at, i.payment_id),
            (InvoiceStatus::Open, None, None)
        );
    }

    #[test]
    fn pay_only_once() {
        let mut i = invoice();
        i.pay(Utc::now()).unwrap();
        assert!(i.paid_at.is_some());
        assert_eq!(slug(i.pay(Utc::now())), "invoice-not-payable");
    }

    #[test]
    fn settle_is_idempotent_for_the_same_payment_only() {
        let (mut i, payment) = (invoice(), Uuid::new_v4());
        i.settle(payment, Utc::now()).unwrap();
        let paid_at = i.paid_at;
        i.settle(payment, Utc::now()).unwrap();
        assert_eq!(i.paid_at, paid_at);
        assert_eq!(slug(i.settle(Uuid::new_v4(), Utc::now())), "invoice-not-payable");

        let mut voided = invoice();
        voided.void().unwrap();
        assert_eq!(slug(voided.settle(payment, Utc::now())), "invoice-not-payable");
    }

    #[test]
    fn void_is_idempotent_but_never_voids_a_paid_invoice() {
        let mut i = invoice();
        i.void().unwrap();
        i.void().unwrap();
        assert_eq!(i.status, InvoiceStatus::Void);

        let mut paid = invoice();
        paid.pay(Utc::now()).unwrap();
        assert_eq!(slug(paid.void()), "invoice-not-voidable");
    }

    #[test]
    fn statuses_round_trip_and_unknown_values_fail() {
        for s in [InvoiceStatus::Open, InvoiceStatus::Paid, InvoiceStatus::Void] {
            assert_eq!(InvoiceStatus::from_db(s.as_db()).unwrap(), s);
        }
        assert!(InvoiceStatus::from_db("REFUNDED").is_err());
    }
}
