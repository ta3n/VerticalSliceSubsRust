use axum::http::StatusCode;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::error::{AppError, AppResult, Problem};
use crate::shared::time::add_months;

/// Numeric values are the wire contract (Active = 1, Canceled = 2, Paused = 3); the database stores the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionStatus {
    Active = 1,
    Canceled = 2,
    Paused = 3,
}

impl SubscriptionStatus {
    pub fn code(self) -> i32 {
        self as i32
    }

    pub fn as_db(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Canceled => "CANCELED",
            Self::Paused => "PAUSED",
        }
    }

    /// Exact, case-sensitive match on ACTIVE / CANCELED / PAUSED.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ACTIVE" => Some(Self::Active),
            "CANCELED" => Some(Self::Canceled),
            "PAUSED" => Some(Self::Paused),
            _ => None,
        }
    }

    pub fn from_db(value: &str) -> AppResult<Self> {
        Self::parse(value)
            .ok_or_else(|| AppError::internal(format!("Unknown subscription status '{value}' in database.")))
    }
}

/// The interval an invoice covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BilledPeriod {
    pub start: NaiveDate,
    pub end: NaiveDate,
}

/// Subscription aggregate: identity, price and the lifecycle state machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Subscription {
    pub id: Uuid,
    pub service_name: String,
    pub price: Decimal,
    pub start_date: NaiveDate,
    pub trial_ends_at: Option<NaiveDate>,
    pub status: SubscriptionStatus,
    // Internal billing-period tracking; not part of the public response.
    pub current_period_start: NaiveDate,
    pub current_period_end: NaiveDate,
}

impl Subscription {
    pub fn create(
        service_name: String,
        price: Decimal,
        start_date: NaiveDate,
        trial_ends_at: Option<NaiveDate>,
    ) -> AppResult<Self> {
        // The trial (when present) is the first billing period; otherwise assume monthly billing.
        let first_period_end = match trial_ends_at {
            Some(trial) => trial,
            None => add_months(start_date, 1)?,
        };
        Ok(Self {
            id: Uuid::new_v4(),
            service_name,
            price,
            start_date,
            trial_ends_at,
            status: SubscriptionStatus::Active,
            current_period_start: start_date,
            current_period_end: first_period_end,
        })
    }

    pub fn cancel(&mut self) -> AppResult<()> {
        if self.status == SubscriptionStatus::Canceled {
            return Err(problems::already_canceled().into());
        }
        self.status = SubscriptionStatus::Canceled;
        Ok(())
    }

    pub fn pause(&mut self) -> AppResult<()> {
        if self.status != SubscriptionStatus::Active {
            return Err(problems::invalid_transition(self.status, SubscriptionStatus::Paused).into());
        }
        self.status = SubscriptionStatus::Paused;
        Ok(())
    }

    pub fn resume(&mut self) -> AppResult<()> {
        if self.status != SubscriptionStatus::Paused {
            return Err(problems::invalid_transition(self.status, SubscriptionStatus::Active).into());
        }
        self.status = SubscriptionStatus::Active;
        Ok(())
    }

    /// Advances the billing period by one month and returns the period just entered. Only active subscriptions renew.
    pub fn renew(&mut self) -> AppResult<BilledPeriod> {
        if self.status != SubscriptionStatus::Active {
            return Err(problems::invalid_transition(self.status, SubscriptionStatus::Active).into());
        }
        let period = BilledPeriod {
            start: self.current_period_end,
            end: add_months(self.current_period_end, 1)?,
        };
        self.current_period_start = period.start;
        self.current_period_end = period.end;
        Ok(period)
    }
}

pub mod problems {
    use super::*;

    pub fn not_found(id: Uuid) -> Problem {
        Problem::new(
            StatusCode::NOT_FOUND,
            "subscription-not-found",
            "Subscription not found",
            format!("Subscription {id} was not found."),
        )
        .with("subscriptionId", id)
    }

    /// 400 with the original message kept in `detail` and in the legacy `error` member.
    pub fn already_canceled() -> Problem {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "subscription-already-canceled",
            "Subscription already canceled",
            "Subscription already canceled.".to_owned(),
        )
        .with("error", "Subscription already canceled.")
    }

    pub fn invalid_transition(from: SubscriptionStatus, to: SubscriptionStatus) -> Problem {
        Problem::new(
            StatusCode::CONFLICT,
            "invalid-subscription-transition",
            "Invalid subscription state transition",
            format!("Cannot move a {} subscription to {}.", from.as_db(), to.as_db()),
        )
        .with("from", from.as_db())
        .with("to", to.as_db())
    }

    pub fn invalid_cursor() -> Problem {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "invalid-cursor",
            "Invalid pagination cursor",
            "The cursor query parameter is not a valid page token.".to_owned(),
        )
    }

    pub fn invalid_status_filter(status: &str) -> Problem {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "invalid-subscription-status",
            "Invalid subscription status filter",
            format!("status must be ACTIVE, CANCELED or PAUSED, was: {status}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn new(trial: Option<NaiveDate>) -> Subscription {
        Subscription::create("Netflix".into(), Decimal::ONE, date(2026, 1, 31), trial).unwrap()
    }

    fn slug(result: AppResult<impl std::fmt::Debug>) -> String {
        result.unwrap_err().into_problem().slug.into_owned()
    }

    #[test]
    fn the_first_period_is_the_trial_or_one_month() {
        let s = new(None);
        assert_eq!(
            (s.current_period_start, s.current_period_end),
            (date(2026, 1, 31), date(2026, 2, 28))
        );
        assert_eq!(new(Some(date(2026, 2, 7))).current_period_end, date(2026, 2, 7));
        assert_eq!(s.status, SubscriptionStatus::Active);
    }

    #[test]
    fn renew_advances_one_month_from_the_period_end() {
        let mut s = new(None);
        assert_eq!(
            s.renew().unwrap(),
            BilledPeriod {
                start: date(2026, 2, 28),
                end: date(2026, 3, 28)
            }
        );
        assert_eq!(s.current_period_end, date(2026, 3, 28));
    }

    #[test]
    fn lifecycle_transitions_follow_the_state_machine() {
        let mut s = new(None);
        s.pause().unwrap();
        assert_eq!(slug(s.pause()), "invalid-subscription-transition");
        assert_eq!(slug(s.renew()), "invalid-subscription-transition");
        s.resume().unwrap();
        assert_eq!(slug(s.resume()), "invalid-subscription-transition");
        s.cancel().unwrap();
        assert_eq!(slug(s.cancel()), "subscription-already-canceled");
        assert_eq!(s.status.code(), 2);
    }

    #[test]
    fn invalid_transition_carries_from_and_to() {
        let p = problems::invalid_transition(SubscriptionStatus::Paused, SubscriptionStatus::Active);
        assert_eq!(
            p.detail.as_deref(),
            Some("Cannot move a PAUSED subscription to ACTIVE.")
        );
        assert_eq!(p.status, StatusCode::CONFLICT);
    }

    #[test]
    fn statuses_round_trip_and_unknown_values_fail() {
        for s in [
            SubscriptionStatus::Active,
            SubscriptionStatus::Canceled,
            SubscriptionStatus::Paused,
        ] {
            assert_eq!(SubscriptionStatus::from_db(s.as_db()).unwrap(), s);
        }
        assert!(SubscriptionStatus::from_db("DELETED").is_err());
        assert_eq!(SubscriptionStatus::parse("active"), None);
    }
}
