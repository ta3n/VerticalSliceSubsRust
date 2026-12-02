//! Versioned SQL migrations (`migrations/V{n}__{description}.sql`, embedded in the binary), journaled in
//! `schema_migrations` exactly like the .NET migrator does (version, description, SHA-256 of the LF-normalised
//! script), so a database migrated by either tool is up to date for the other. An applied migration whose
//! checksum changed is a hard failure. A session-level advisory lock serialises concurrent runners; each script
//! and its journal row commit in one transaction.

use sha2::{Digest, Sha256};
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection, Row};

const ADVISORY_LOCK_KEY: i64 = 727_274_001;

macro_rules! migration {
    ($file:literal) => {
        ($file, include_str!(concat!("../../migrations/", $file)))
    };
}

/// Every file of `migrations/`; a test checks that none is missing.
const FILES: &[(&str, &str)] = &[
    migration!("V1__create_subscriptions.sql"),
    migration!("V2__create_plans.sql"),
    migration!("V3__create_invoices.sql"),
    migration!("V4__add_subscription_period_columns.sql"),
    migration!("V5__index_subscription_search.sql"),
    migration!("V6__s2s_outbox_and_payment_reference.sql"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    pub version: i32,
    pub description: &'static str,
    pub sql: &'static str,
    pub checksum: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error("Migration V{version} ({description}) was modified after it was applied.")]
    Modified { version: i32, description: String },
    #[error("migration V{version} failed: {source}")]
    Script { version: i32, source: sqlx::Error },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// The embedded migrations in version order.
pub fn embedded() -> Vec<Migration> {
    let mut migrations: Vec<Migration> = FILES
        .iter()
        .map(|(file, sql)| {
            let (version, description) = file
                .strip_prefix('V')
                .and_then(|rest| rest.strip_suffix(".sql"))
                .and_then(|rest| rest.split_once("__"))
                .expect("migration file names follow V{n}__{description}.sql");
            Migration {
                version: version.parse().expect("migration version is a number"),
                description,
                sql,
                checksum: checksum(sql),
            }
        })
        .collect();
    migrations.sort_by_key(|m| m.version);
    migrations
}

pub fn checksum(sql: &str) -> String {
    let normalized = sql.replace("\r\n", "\n");
    Sha256::digest(normalized.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Applies the pending migrations and returns how many this run applied.
pub async fn run(options: &PgConnectOptions) -> Result<usize, MigrationError> {
    let migrations = embedded();
    let mut connection = PgConnection::connect_with(options).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(ADVISORY_LOCK_KEY)
        .execute(&mut connection)
        .await?;

    let result = apply(&mut connection, &migrations).await;

    // Also released when the session ends, so a failed unlock is not worth masking the real result.
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(ADVISORY_LOCK_KEY)
        .execute(&mut connection)
        .await;
    let _ = connection.close().await;

    if let Ok(applied) = result {
        tracing::info!(applied, total = migrations.len(), "Schema is up to date");
    }
    result
}

async fn apply(connection: &mut PgConnection, migrations: &[Migration]) -> Result<usize, MigrationError> {
    let applied = applied_versions(connection, migrations).await?;
    let mut count = 0;
    for migration in migrations.iter().filter(|m| !applied.contains(&m.version)) {
        let mut tx = connection.begin().await?;
        sqlx::raw_sql(migration.sql)
            .execute(&mut *tx)
            .await
            .map_err(|source| MigrationError::Script {
                version: migration.version,
                source,
            })?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version     INTEGER      NOT NULL PRIMARY KEY,
                description VARCHAR(200) NOT NULL,
                checksum    CHAR(64)     NOT NULL,
                applied_at  TIMESTAMPTZ  NOT NULL DEFAULT now()
            )",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO schema_migrations (version, description, checksum) VALUES ($1, $2, $3)")
            .bind(migration.version)
            .bind(migration.description)
            .bind(&migration.checksum)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::info!(
            version = migration.version,
            description = migration.description,
            "Applied migration"
        );
        count += 1;
    }
    Ok(count)
}

/// Versions already applied; fails when a known migration's checksum no longer matches.
async fn applied_versions(
    connection: &mut PgConnection,
    known: &[Migration],
) -> Result<Vec<i32>, MigrationError> {
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('schema_migrations') IS NOT NULL")
        .fetch_one(&mut *connection)
        .await?;
    if !exists {
        return Ok(Vec::new());
    }
    let rows = sqlx::query("SELECT version, description, checksum FROM schema_migrations")
        .fetch_all(&mut *connection)
        .await?;
    let mut versions = Vec::with_capacity(rows.len());
    for row in rows {
        let version: i32 = row.try_get("version")?;
        // Versions this binary does not know (a newer release ran) are left alone.
        let Some(migration) = known.iter().find(|m| m.version == version) else {
            continue;
        };
        let stored: String = row.try_get("checksum")?;
        if stored.trim() != migration.checksum {
            return Err(MigrationError::Modified {
                version,
                description: row.try_get("description")?,
            });
        }
        versions.push(version);
    }
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_migration_file_is_embedded_in_version_order() {
        let mut on_disk: Vec<String> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".sql"))
            .collect();
        on_disk.sort();
        let mut embedded_files: Vec<String> = FILES.iter().map(|(f, _)| (*f).to_owned()).collect();
        embedded_files.sort();
        assert_eq!(on_disk, embedded_files);

        let versions: Vec<i32> = embedded().iter().map(|m| m.version).collect();
        assert_eq!(versions, (1..=versions.len() as i32).collect::<Vec<_>>());
    }

    #[test]
    fn checksums_ignore_line_endings() {
        assert_eq!(checksum("a\r\nb"), checksum("a\nb"));
        assert_eq!(checksum("").len(), 64);
    }
}
