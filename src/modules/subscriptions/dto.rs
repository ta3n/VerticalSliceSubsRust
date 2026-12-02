use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::model::Subscription;
use crate::error::AppResult;
use crate::modules::invoices::dto::InvoiceResponse;
use crate::shared::json::RequestBody;
use crate::shared::validation::ValidationErrors;

/// Public contract: the original six fields. Also the cached representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionResponse {
    pub id: Uuid,
    pub service_name: String,
    pub price: Decimal,
    pub start_date: NaiveDate,
    pub trial_ends_at: Option<NaiveDate>,
    /// 1 = active, 2 = canceled, 3 = paused
    pub status: i32,
}

impl From<&Subscription> for SubscriptionResponse {
    fn from(s: &Subscription) -> Self {
        Self {
            id: s.id,
            service_name: s.service_name.clone(),
            price: s.price.normalize(),
            start_date: s.start_date,
            trial_ends_at: s.trial_ends_at,
            status: s.status.code(),
        }
    }
}

/// Request body. Optional members let validation report "missing" instead of failing to bind.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateSubscriptionRequest {
    pub service_name: Option<String>,
    pub price: Option<Decimal>,
    pub start_date: Option<NaiveDate>,
    pub trial_ends_at: Option<NaiveDate>,
}

impl RequestBody for CreateSubscriptionRequest {
    const FIELDS: &'static [&'static str] = &["serviceName", "price", "startDate", "trialEndsAt"];
}

/// A validated create request.
pub struct NewSubscription {
    pub service_name: String,
    pub price: Decimal,
    pub start_date: NaiveDate,
    pub trial_ends_at: Option<NaiveDate>,
}

impl CreateSubscriptionRequest {
    pub fn validate(self) -> AppResult<NewSubscription> {
        // NUMERIC(57,28) holds more than a 96-bit decimal reads back; everything below 10^28 round-trips.
        let max_price = Decimal::from_i128_with_scale(10_000_000_000_000_000_000_000_000_000, 0);
        let mut errors = ValidationErrors::default();
        errors.not_blank("serviceName", self.service_name.as_deref(), 100);
        match self.price {
            None => errors.add("price", "must not be null"),
            Some(p) if p <= Decimal::ZERO => errors.add("price", "must be greater than 0"),
            Some(p) if p >= max_price => {
                errors.add("price", "must be less than 10000000000000000000000000000")
            }
            Some(_) => {}
        }
        match (self.start_date, self.trial_ends_at) {
            (None, _) => errors.add("startDate", "must not be null"),
            (Some(start), Some(trial)) if trial <= start => {
                errors.add("trialEndsAt", "must be after startDate")
            }
            _ => {}
        }
        errors.into_result()?;
        Ok(NewSubscription {
            service_name: self.service_name.expect("validated"),
            price: self.price.expect("validated"),
            start_date: self.start_date.expect("validated"),
            trial_ends_at: self.trial_ends_at,
        })
    }
}

/// The search body. All members are optional; an empty body is the first unfiltered page.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchSubscriptionsRequest {
    /// ACTIVE, CANCELED or PAUSED
    pub status: Option<String>,
    /// 1..100, default 20
    pub limit: Option<i32>,
    pub cursor: Option<String>,
}

impl RequestBody for SearchSubscriptionsRequest {
    const FIELDS: &'static [&'static str] = &["status", "limit", "cursor"];
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchSubscriptionsResult {
    pub items: Vec<SubscriptionResponse>,
    pub next_cursor: Option<String>,
}

/// The renewed subscription plus the invoice issued for the period just entered.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenewSubscriptionResult {
    pub subscription: SubscriptionResponse,
    pub invoice: InvoiceResponse,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn request(
        name: Option<&str>,
        price: Option<&str>,
        start: Option<&str>,
        trial: Option<&str>,
    ) -> CreateSubscriptionRequest {
        CreateSubscriptionRequest {
            service_name: name.map(str::to_owned),
            price: price.map(|p| Decimal::from_str(p).unwrap()),
            start_date: start.map(|d| d.parse().unwrap()),
            trial_ends_at: trial.map(|d| d.parse().unwrap()),
        }
    }

    fn failing_fields(r: CreateSubscriptionRequest) -> Vec<String> {
        let problem = r.validate().err().unwrap().into_problem();
        problem.errors.unwrap().into_iter().map(|(f, _)| f).collect()
    }

    #[test]
    fn valid_requests_pass() {
        let ok = request(
            Some("Netflix"),
            Some("0.0000000000000000000000000001"),
            Some("2026-09-05"),
            None,
        );
        assert!(ok.validate().is_ok());
        let max = request(
            Some(&"n".repeat(100)),
            Some("9999999999999999999999999999"),
            Some("2026-09-05"),
            Some("2026-09-06"),
        );
        assert!(max.validate().is_ok());
    }

    #[test]
    fn each_invalid_field_is_reported() {
        assert_eq!(
            failing_fields(request(None, None, None, None)),
            ["serviceName", "price", "startDate"]
        );
        assert_eq!(
            failing_fields(request(Some(" "), Some("1"), Some("2026-09-05"), None)),
            ["serviceName"]
        );
        assert_eq!(
            failing_fields(request(
                Some(&"x".repeat(101)),
                Some("1"),
                Some("2026-09-05"),
                None
            )),
            ["serviceName"]
        );
        assert_eq!(
            failing_fields(request(Some("a"), Some("0"), Some("2026-09-05"), None)),
            ["price"]
        );
        assert_eq!(
            failing_fields(request(Some("a"), Some("-5"), Some("2026-09-05"), None)),
            ["price"]
        );
        assert_eq!(
            failing_fields(request(
                Some("a"),
                Some("10000000000000000000000000000"),
                Some("2026-09-05"),
                None
            )),
            ["price"]
        );
        assert_eq!(
            failing_fields(request(
                Some("a"),
                Some("1"),
                Some("2026-09-05"),
                Some("2026-09-05")
            )),
            ["trialEndsAt"]
        );
    }

    #[test]
    fn response_has_exactly_the_six_contract_fields() {
        let s = Subscription::create(
            "n".into(),
            Decimal::from_str("12.500").unwrap(),
            "2026-09-05".parse().unwrap(),
            None,
        )
        .unwrap();
        let json = serde_json::to_value(SubscriptionResponse::from(&s)).unwrap();
        let keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys.len(), 6);
        assert_eq!(json["price"].to_string(), "12.5");
        assert_eq!(json["trialEndsAt"], serde_json::Value::Null);
    }
}
