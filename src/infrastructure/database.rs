use sea_orm::{DatabaseConnection, SqlxPostgresConnector};
use sqlx::postgres::PgPoolOptions;

use crate::config::PostgresSettings;

/// The SeaORM connection over a lazily connecting pool: the service starts while the database is still coming
/// up and readiness reports it; only a malformed connection string fails startup.
pub fn connect(settings: &PostgresSettings) -> DatabaseConnection {
    let pool = PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .min_connections(settings.min_connections)
        .acquire_timeout(settings.acquire_timeout)
        .connect_lazy_with(settings.options.clone());
    SqlxPostgresConnector::from_sqlx_postgres_pool(pool)
}
