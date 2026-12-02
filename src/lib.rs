pub mod app;
pub mod config;
pub mod error;
pub mod health;
pub mod infrastructure;
pub mod middleware;
pub mod modules;
pub mod openapi;
pub mod shared;
pub mod state;
pub mod telemetry;

/// Client and server stubs generated from `proto/billing.proto` (the server is only used by tests).
#[allow(clippy::all, clippy::pedantic)]
pub mod billing_proto {
    tonic::include_proto!("billing.v1");
}
