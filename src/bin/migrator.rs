//! Usage: `migrator [connection-string]`; the connection string may also come from `ConnectionStrings__Postgres`.
//! Applies the embedded `migrations/V*.sql` scripts not yet recorded in `schema_migrations`.
//! Exit codes: 0 applied (or nothing to do), 1 failed, 2 no connection string.

use std::process::ExitCode;

use subscription_management::config::{Env, parse_postgres};
use subscription_management::infrastructure::migrations;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    let env = Env::from_process();
    let argument = std::env::args().nth(1).filter(|a| !a.trim().is_empty());
    let Some(connection_string) =
        argument.or_else(|| env.get("ConnectionStrings__Postgres").map(str::to_owned))
    else {
        eprintln!("No connection string. Pass it as the first argument or set ConnectionStrings__Postgres.");
        return ExitCode::from(2);
    };

    tracing_subscriber::fmt().with_target(false).init();

    let settings = match parse_postgres(&connection_string) {
        Ok(settings) => settings,
        Err(e) => {
            tracing::error!(error = %e, "Migration failed");
            return ExitCode::FAILURE;
        }
    };
    match migrations::run(&settings.options).await {
        Ok(0) => {
            tracing::info!("Database is up to date");
            ExitCode::SUCCESS
        }
        Ok(applied) => {
            tracing::info!(applied, "Migrations applied");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "Migration failed");
            ExitCode::FAILURE
        }
    }
}
