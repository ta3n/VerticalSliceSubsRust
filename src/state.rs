use std::sync::Arc;

use sqlx::PgPool;

use crate::infrastructure::billing::BillingGateway;
use crate::infrastructure::cache::DistributedCache;
use crate::modules::subscriptions::cache::SubscriptionCache;

/// Shared dependencies of the handlers, built once at startup (see `app::build_state`).
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub cache: Arc<DistributedCache>,
    pub subscription_cache: SubscriptionCache,
    pub billing: Arc<BillingGateway>,
    /// Whether the API writes messages for the other services; off unless a Relay drains the table.
    pub outbox_enabled: bool,
}
