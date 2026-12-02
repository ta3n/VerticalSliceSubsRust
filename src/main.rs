use std::process::ExitCode;

use subscription_management::config::{Env, Settings};
use subscription_management::{app, health, telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    let env = Env::from_process();
    let args: Vec<String> = std::env::args().collect();

    // `subscription-api healthcheck [url]`: probe the liveness endpoint and exit 0/1.
    if args.get(1).map(String::as_str) == Some("healthcheck") {
        return ExitCode::from(health::probe(args.get(2).map(String::as_str), &env).await);
    }

    let _telemetry = telemetry::init(&env);
    let settings = match Settings::from_env(&env) {
        Ok(settings) => settings,
        Err(e) => {
            tracing::error!(error = %e, "Invalid configuration");
            return ExitCode::FAILURE;
        }
    };
    let state = match app::build_state(&settings) {
        Ok(state) => state,
        Err(e) => {
            tracing::error!(error = %e, "Startup failed");
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(settings.listen).await {
        Ok(listener) => listener,
        Err(e) => {
            tracing::error!(error = %e, address = %settings.listen, "Cannot listen");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(address = %settings.listen, "Now listening");
    match app::serve(listener, app::router(state, &settings)).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "Server failed");
            ExitCode::FAILURE
        }
    }
}
