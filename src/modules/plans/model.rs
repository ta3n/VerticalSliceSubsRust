use axum::http::StatusCode;
use rust_decimal::Decimal;

use crate::error::Problem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanInterval {
    Month,
    Year,
}

impl PlanInterval {
    pub fn as_db(self) -> &'static str {
        match self {
            Self::Month => "MONTH",
            Self::Year => "YEAR",
        }
    }

    /// Exact, case-sensitive.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "MONTH" => Some(Self::Month),
            "YEAR" => Some(Self::Year),
            _ => None,
        }
    }
}

/// Billing-plan catalog entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub code: String,
    pub name: String,
    pub amount: Decimal,
    pub currency: String,
    pub interval: PlanInterval,
    pub trial_days: i32,
    pub active: bool,
}

pub mod problems {
    use super::*;

    pub fn not_found(code: &str) -> Problem {
        Problem::new(
            StatusCode::NOT_FOUND,
            "plan-not-found",
            "Plan not found",
            format!("Plan {code} does not exist or is inactive."),
        )
        .with("planCode", code)
    }

    pub fn duplicate(code: &str) -> Problem {
        Problem::new(
            StatusCode::CONFLICT,
            "plan-already-exists",
            "Plan already exists",
            format!("A plan with code {code} already exists."),
        )
        .with("planCode", code)
    }
}
