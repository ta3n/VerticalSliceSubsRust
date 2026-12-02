use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::model::{Plan, PlanInterval};
use crate::error::AppResult;
use crate::shared::json::RequestBody;
use crate::shared::money::round4;
use crate::shared::validation::ValidationErrors;

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanResponse {
    pub code: String,
    pub name: String,
    pub amount: Decimal,
    pub currency: String,
    /// MONTH or YEAR
    pub interval: &'static str,
    pub trial_days: i32,
    pub active: bool,
}

impl From<&Plan> for PlanResponse {
    fn from(p: &Plan) -> Self {
        Self {
            code: p.code.clone(),
            name: p.name.clone(),
            amount: p.amount,
            currency: p.currency.clone(),
            interval: p.interval.as_db(),
            trial_days: p.trial_days,
            active: p.active,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlanList {
    pub items: Vec<PlanResponse>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatePlanRequest {
    pub code: Option<String>,
    pub name: Option<String>,
    pub amount: Option<Decimal>,
    pub currency: Option<String>,
    /// MONTH or YEAR
    pub interval: Option<String>,
    #[serde(default)]
    pub trial_days: i32,
}

impl RequestBody for CreatePlanRequest {
    const FIELDS: &'static [&'static str] = &["code", "name", "amount", "currency", "interval", "trialDays"];
}

impl CreatePlanRequest {
    /// The plan to insert: active, amount as `NUMERIC(20,4)` stores it.
    pub fn validate(self) -> AppResult<Plan> {
        let mut errors = ValidationErrors::default();
        errors.not_blank("code", self.code.as_deref(), 64);
        errors.not_blank("name", self.name.as_deref(), 200);
        match self.amount {
            None => errors.add("amount", "must not be null"),
            Some(a) if a < Decimal::ZERO => errors.add("amount", "must be greater than or equal to 0"),
            Some(_) => {}
        }
        match self.currency.as_deref() {
            None => errors.add("currency", "must not be blank"),
            Some(c) if c.trim().is_empty() => errors.add("currency", "must not be blank"),
            Some(c) if c.chars().count() != 3 => errors.add("currency", "size must be between 3 and 3"),
            Some(_) => {}
        }
        let interval = match self.interval.as_deref().filter(|i| !i.trim().is_empty()) {
            None => {
                errors.add("interval", "must not be blank");
                None
            }
            Some(i) => {
                let parsed = PlanInterval::parse(i);
                if parsed.is_none() {
                    errors.add("interval", "must be MONTH or YEAR");
                }
                parsed
            }
        };
        if self.trial_days < 0 {
            errors.add("trialDays", "must be greater than or equal to 0");
        } else if self.trial_days > 365 {
            errors.add("trialDays", "must be less than or equal to 365");
        }
        errors.into_result()?;
        Ok(Plan {
            code: self.code.expect("validated"),
            name: self.name.expect("validated"),
            amount: round4(self.amount.expect("validated")),
            currency: self.currency.expect("validated"),
            interval: interval.expect("validated"),
            trial_days: self.trial_days,
            active: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> CreatePlanRequest {
        CreatePlanRequest {
            code: Some("pro".into()),
            name: Some("Pro".into()),
            amount: Some(Decimal::new(12, 0)),
            currency: Some("USD".into()),
            interval: Some("MONTH".into()),
            trial_days: 14,
        }
    }

    fn failing(r: CreatePlanRequest) -> Vec<String> {
        r.validate()
            .unwrap_err()
            .into_problem()
            .errors
            .unwrap()
            .into_iter()
            .map(|(f, _)| f)
            .collect()
    }

    #[test]
    fn a_valid_plan_is_active_with_a_four_decimal_amount() {
        let plan = request().validate().unwrap();
        assert!(plan.active);
        assert_eq!(plan.amount.to_string(), "12.0000");
        assert_eq!(plan.interval, PlanInterval::Month);
    }

    #[test]
    fn each_rule_names_its_field() {
        assert_eq!(
            failing(CreatePlanRequest {
                code: Some("x".repeat(65)),
                ..request()
            }),
            ["code"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                name: Some(" ".into()),
                ..request()
            }),
            ["name"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                amount: None,
                ..request()
            }),
            ["amount"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                amount: Some(Decimal::new(-1, 2)),
                ..request()
            }),
            ["amount"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                currency: Some("US".into()),
                ..request()
            }),
            ["currency"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                currency: None,
                ..request()
            }),
            ["currency"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                interval: Some("WEEK".into()),
                ..request()
            }),
            ["interval"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                interval: Some("".into()),
                ..request()
            }),
            ["interval"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                trial_days: 366,
                ..request()
            }),
            ["trialDays"]
        );
        assert_eq!(
            failing(CreatePlanRequest {
                trial_days: -1,
                ..request()
            }),
            ["trialDays"]
        );
    }
}
