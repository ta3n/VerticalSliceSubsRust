//! The Billing service as this API uses it: renewal quotes and the state of the renewal saga, over the gRPC
//! contract shared with the .NET services (`proto/billing.proto`). On the wire decimals are invariant strings,
//! dates `yyyy-MM-dd` and timestamps ISO 8601.

use std::future::Future;
use std::str::FromStr;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::{DateTime, NaiveDateTime, Utc};
use rust_decimal::Decimal;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Status};
use uuid::Uuid;

use crate::billing_proto::billing_service_client::BillingServiceClient;
use crate::billing_proto::{GetRenewalRequest, RenewalQuoteRequest};
use crate::error::{AppError, AppResult, Problem};
use crate::modules::subscriptions::model::BilledPeriod;
use crate::telemetry;

/// Covers every attempt of a call, so a request never waits longer than this for Billing.
const DEADLINE: Duration = Duration::from_secs(2);
const MAX_ATTEMPTS: u32 = 3;
const INITIAL_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(1);

/// What Billing charges for one renewal period: the price plus tax.
#[derive(Debug, Clone, PartialEq)]
pub struct RenewalQuote {
    pub net: Decimal,
    pub tax: Decimal,
    pub total: Decimal,
}

/// State of the saga in Billing that collects one renewal invoice.
#[derive(Debug, Clone, PartialEq)]
pub struct RenewalStatus {
    pub invoice_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub state: String,
    pub failure_reason: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
}

pub enum BillingGateway {
    /// `Billing:GrpcAddress` is not set: every call is a 503, with no lookup or retry.
    Unconfigured,
    Grpc(BillingServiceClient<Channel>),
}

pub mod problems {
    use super::*;

    pub fn not_configured() -> Problem {
        Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "billing-not-configured",
            "Billing is not configured",
            "Renewal collection needs Billing:GrpcAddress and Outbox:Enabled.".to_owned(),
        )
    }

    pub fn quote_unavailable() -> Problem {
        Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "quote-unavailable",
            "Renewal quote unavailable",
            "Billing did not return a renewal quote in time.".to_owned(),
        )
    }

    pub fn unavailable() -> Problem {
        Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "billing-unavailable",
            "Billing unavailable",
            "Billing did not answer in time.".to_owned(),
        )
    }

    pub fn renewal_not_found(invoice_id: Uuid) -> Problem {
        Problem::new(
            StatusCode::NOT_FOUND,
            "renewal-not-found",
            "Renewal not found",
            format!("Billing has no renewal for invoice {invoice_id}."),
        )
        .with("invoiceId", invoice_id)
    }
}

impl BillingGateway {
    /// The channel connects lazily, so Billing may start after this service; the address was validated by config.
    pub fn new(address: Option<&str>) -> Result<Self, tonic::transport::Error> {
        Ok(match address {
            None => Self::Unconfigured,
            Some(address) => Self::Grpc(BillingServiceClient::new(
                Endpoint::from_shared(address.to_owned())?.connect_lazy(),
            )),
        })
    }

    pub async fn get_renewal_quote(
        &self,
        subscription_id: Uuid,
        price: Decimal,
        currency: &str,
        period: BilledPeriod,
    ) -> AppResult<RenewalQuote> {
        let Self::Grpc(client) = self else {
            return Err(problems::not_configured().into());
        };
        let request = RenewalQuoteRequest {
            subscription_id: subscription_id.to_string(),
            price: price.to_string(),
            currency: currency.to_owned(),
            period_start: period.start.format("%Y-%m-%d").to_string(),
            period_end: period.end.format("%Y-%m-%d").to_string(),
        };
        let reply = with_retry(|timeout| {
            let mut client = client.clone();
            let request = grpc_request(request.clone(), timeout);
            async move { client.get_renewal_quote(request).await.map(|r| r.into_inner()) }
        })
        .await
        .map_err(|status| match status.code() {
            Code::Unavailable | Code::DeadlineExceeded => problems::quote_unavailable().into(),
            _ => AppError::internal(format!("Billing GetRenewalQuote failed: {status}")),
        })?;
        Ok(RenewalQuote {
            net: parse_decimal(&reply.net)?,
            tax: parse_decimal(&reply.tax)?,
            total: parse_decimal(&reply.total)?,
        })
    }

    pub async fn get_renewal(&self, invoice_id: Uuid) -> AppResult<RenewalStatus> {
        let Self::Grpc(client) = self else {
            return Err(problems::not_configured().into());
        };
        let request = GetRenewalRequest {
            invoice_id: invoice_id.to_string(),
        };
        let reply = with_retry(|timeout| {
            let mut client = client.clone();
            let request = grpc_request(request.clone(), timeout);
            async move { client.get_renewal(request).await.map(|r| r.into_inner()) }
        })
        .await
        .map_err(|status| match status.code() {
            Code::NotFound => problems::renewal_not_found(invoice_id).into(),
            Code::Unavailable | Code::DeadlineExceeded => problems::unavailable().into(),
            _ => AppError::internal(format!("Billing GetRenewal failed: {status}")),
        })?;
        Ok(RenewalStatus {
            invoice_id,
            payment_id: Uuid::parse_str(&reply.payment_id).ok(),
            state: reply.state,
            // proto3 strings are never null
            failure_reason: Some(reply.failure_reason).filter(|r| !r.is_empty()),
            updated_at: parse_instant(&reply.updated_at),
        })
    }
}

fn grpc_request<T>(message: T, timeout: Duration) -> tonic::Request<T> {
    let mut request = tonic::Request::new(message);
    request.set_timeout(timeout);
    telemetry::inject_into(request.metadata_mut());
    request
}

/// gRPC retry policy of the source: both calls are read-only, so a call that failed with UNAVAILABLE is
/// retried (3 attempts, exponential backoff with jitter), all within one overall deadline.
async fn with_retry<T, F, Fut>(mut call: F) -> Result<T, Status>
where
    F: FnMut(Duration) -> Fut,
    Fut: Future<Output = Result<T, Status>>,
{
    let deadline = tokio::time::Instant::now() + DEADLINE;
    let mut backoff = INITIAL_BACKOFF;
    for attempt in 1..=MAX_ATTEMPTS {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, call(remaining)).await {
            Err(_) => break,
            // The server enforces the propagated `grpc-timeout` too (tonic answers CANCELLED): whatever the
            // code, a call that ended at the deadline ran out of time.
            Ok(Err(_)) if tokio::time::Instant::now() >= deadline => break,
            Ok(Err(status)) if status.code() == Code::Unavailable && attempt < MAX_ATTEMPTS => {
                let jittered = backoff.mul_f64(rand::random::<f64>());
                tokio::time::sleep(
                    jittered.min(deadline.saturating_duration_since(tokio::time::Instant::now())),
                )
                .await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
            Ok(result) => return result,
        }
    }
    Err(Status::deadline_exceeded(
        "Billing did not answer before the deadline",
    ))
}

fn parse_decimal(value: &str) -> AppResult<Decimal> {
    Decimal::from_str(value.trim())
        .map_err(|_| AppError::internal(format!("Billing returned an invalid decimal '{value}'")))
}

/// ISO 8601 with an offset, or without one (taken as UTC).
fn parse_instant(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|d| d.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|n| n.and_utc())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[tokio::test]
    async fn unavailable_is_retried_up_to_three_attempts() {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let result: Result<(), Status> = with_retry(|_| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Err(Status::unavailable("down")) }
        })
        .await;
        assert_eq!(result.unwrap_err().code(), Code::Unavailable);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn other_failures_are_not_retried() {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let result: Result<(), Status> = with_retry(|_| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Err(Status::not_found("none")) }
        })
        .await;
        assert_eq!(result.unwrap_err().code(), Code::NotFound);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_call_ends_at_the_deadline() {
        let result: Result<(), Status> = with_retry(|_| std::future::pending()).await;
        assert_eq!(result.unwrap_err().code(), Code::DeadlineExceeded);
    }

    #[tokio::test]
    async fn an_unconfigured_gateway_is_a_503() {
        let err = BillingGateway::Unconfigured
            .get_renewal(Uuid::nil())
            .await
            .unwrap_err();
        assert_eq!(err.into_problem().slug, "billing-not-configured");
    }

    #[test]
    fn instants_parse_with_or_without_offset() {
        assert_eq!(
            parse_instant("2026-09-05T07:08:09+02:00").unwrap().to_rfc3339(),
            "2026-09-05T05:08:09+00:00"
        );
        assert_eq!(
            parse_instant("2026-09-05T07:08:09.5").unwrap().to_rfc3339(),
            "2026-09-05T07:08:09.500+00:00"
        );
        assert_eq!(parse_instant(""), None);
    }
}
