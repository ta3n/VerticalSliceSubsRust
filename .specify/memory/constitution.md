<!--
Sync Impact Report
- Version change: (template) → 1.0.0
- Principles defined: I. Contract Parity, II. Feature-Based Modules, III. Explicit Dependencies,
  IV. Type-Safe Errors, V. Tested Behaviour, VI. Operational Readiness
- Added sections: Technology Constraints, Development Workflow
- Removed sections: none
- Deferred TODOs: none
-->

# Subscription Management (Rust) Constitution

## Core Principles

### I. Contract Parity (NON-NEGOTIABLE)

The Rust service replaces the .NET Native AOT Subscription API in place. Its externally observable
contract MUST stay identical to the source system at
`VerticalSliceSubsDotNetAOT/src/SubscriptionManagement.Api`:

- HTTP routes, methods, status codes, `Location` headers and JSON field names (camelCase).
- RFC 9457 `application/problem+json` bodies: `type` = `https://api.demo/errors/{slug}`, `title`,
  `status`, `detail`, `instance`, `timestamp`, `traceId`, extension members and `errors`.
- The PostgreSQL schema, the `schema_migrations` journal (version, description, SHA-256 checksum),
  the `outbox_messages` rows (type + camelCase JSON payload + W3C `traceparent`) and the Redis
  cache entry format, so .NET and Rust instances can run side by side against one database.
- The configuration keys the deployment already sets (`ConnectionStrings__Postgres`,
  `ConnectionStrings__Redis`, `Cache__SubscriptionTtl`, `Outbox__Enabled`, `Billing__GrpcAddress`,
  `OpenApi__Enabled`, `Auth__*`, `ASPNETCORE_HTTP_PORTS`, `OTEL_*`).

Rationale: the frontend, the Relay/Billing/Payments services, the k6 suites and the Helm chart all
depend on that contract; a migration that changes it is a rewrite, not a port.

### II. Feature-Based Modules

Code is organised by feature (`modules/subscriptions`, `modules/invoices`, `modules/plans`), each
holding its routes, handlers, domain model and SQL store. Cross-cutting concerns live in
`infrastructure/`, `middleware/` and `shared/`. There is no mediator, no generic repository and no
trait for a single implementation; a trait is introduced only where two implementations exist (for
example the Billing gateway: gRPC vs. unconfigured).

### III. Explicit Dependencies

Dependencies are constructed in `main`/`app` and passed through an `AppState` value; there is no DI
container and no global mutable state. Configuration is read once at startup and invalid
configuration MUST fail the process before it accepts traffic.

### IV. Type-Safe Errors

Every fallible operation returns `Result<T, AppError>`; panics are reserved for programmer errors.
`AppError` is the single place that maps failures to problem responses. Unexpected failures MUST be
logged and rendered as an opaque 500 that never leaks internal detail.

### V. Tested Behaviour

Domain rules (state machines, validation, cursor encoding, money rounding) have unit tests. Every
HTTP endpoint has an integration test against a real PostgreSQL (and Redis where caching matters)
exercising success and the documented failure paths. `cargo fmt --check`, `cargo clippy -D warnings`
and `cargo test` MUST pass before a change is committed.

### VI. Operational Readiness

The service exposes `/health/live`, `/health/ready` (database only) and `/health`; propagates or
generates an `X-Trace-Id` per request; logs structured JSON; exports OpenTelemetry traces when
`OTEL_EXPORTER_OTLP_ENDPOINT` is set; shuts down gracefully on SIGTERM; and ships as a small,
non-root container image with a built-in `healthcheck` sub-command.

## Technology Constraints

- Rust stable (edition 2024), Axum 0.8 on Tokio, SQLx (PostgreSQL, runtime queries with bound
  parameters only), `rust_decimal` for money, `chrono` for dates, `serde` for JSON, `tracing` for
  logs, `redis` for the cache, `tonic` for the Billing gRPC client, `utoipa` for OpenAPI.
- SQL is written by hand in one store per table; string-built SQL may only concatenate fixed
  fragments chosen in code, never values.
- New dependencies require a concrete need that the standard library or an existing dependency does
  not cover.

## Development Workflow

- Work follows Spec Kit: constitution → specify → plan → tasks → implement, with artifacts in
  `specs/<feature>/`.
- Commits are small and conventional (`feat:`, `fix:`, `docs:`, `test:`, `chore:`).
- Out of scope for this repository: the Billing, Payments, Relay and Reporting services, the React
  frontend and the Aspire AppHost; they keep running from the .NET repository and talk to this
  service through the unchanged contract.

## Governance

This constitution supersedes other practices in this repository. Amendments are made by editing this
file with a Sync Impact Report, bumping the version (MAJOR for removed or redefined principles,
MINOR for new principles or sections, PATCH for wording) and updating dependent specs and plans.
Every plan MUST include a Constitution Check; deviations MUST be recorded in its Complexity Tracking
table with a justification.

**Version**: 1.0.0 | **Ratified**: 2026-12-02 | **Last Amended**: 2026-12-02
