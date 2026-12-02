use sqlx::postgres::{PgPool, PgPoolOptions};

use crate::config::PostgresSettings;

/// The pool connects lazily: the service starts while the database is still coming up and readiness reports
/// it; only a malformed connection string fails startup.
pub fn create_pool(settings: &PostgresSettings) -> PgPool {
    PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .min_connections(settings.min_connections)
        .acquire_timeout(settings.acquire_timeout)
        .connect_lazy_with(settings.options.clone())
}
