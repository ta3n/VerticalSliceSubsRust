# Implementation Plan: Subscription API migration to Rust

**Branch**: `001-rust-api-migration` | **Date**: 2026-12-02 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/001-rust-api-migration/spec.md`

## Summary

Port the .NET 10 Native AOT Subscription API and its migrator to a single Rust crate (Axum + Tokio +
SQLx) with feature-based modules, keeping the HTTP contract, PostgreSQL schema, migration journal,
outbox rows, Redis entries, gRPC Billing contract and configuration keys unchanged, so the Rust
binary is a drop-in replacement inside the existing multi-service system. Decisions are recorded in
[research.md](research.md).

## Technical Context

**Language/Version**: Rust 1.100 stable, edition 2024

**Primary Dependencies**: axum 0.8, tokio 1, sea-orm 2.0 (entities, queries) on sqlx 0.9 (postgres,
rust_decimal, chrono, uuid, rustls; also the migrator), rust_decimal, chrono, uuid, serde/serde_json (arbitrary_precision), redis 1.x
(ConnectionManager), moka (in-process fallback cache), tonic 0.14 + prost (Billing client),
jsonwebtoken (OIDC bearer validation) + reqwest (JWKS, healthcheck), utoipa + utoipa-scalar,
tracing + tracing-subscriber (JSON) + opentelemetry-otlp, tower-http (catch-panic), thiserror

**Storage**: PostgreSQL 17 (existing schema, 6 versioned SQL migrations); Redis 7 cache (optional)

**Testing**: `cargo test` — unit tests in modules; one integration test binary (`tests/api`) using
testcontainers (PostgreSQL, Redis), an in-process stub Billing gRPC server and an in-process OIDC
issuer with a fixture RSA key

**Target Platform**: Linux containers (amd64/arm64), macOS for development

**Project Type**: web service (REST API) + CLI migrator, one crate with two binaries

**Performance Goals**: at least the .NET AOT service's throughput on the k6 `load` scenario;
startup < 1 s

**Constraints**: image < 50 MB, non-root, no shell needed for the health probe; no contract drift

**Scale/Scope**: 17 business endpoints, 3 health endpoints, 2 docs endpoints, 6 migrations

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| Principle | Gate | Status |
|---|---|---|
| I. Contract Parity | Routes, problems, schema, journal, outbox, cache layout, config keys preserved (see contracts/) | PASS |
| II. Feature-Based Modules | `modules/{subscriptions,invoices,plans}`; only trait: `BillingGateway` (2 impls + test stub) | PASS |
| III. Explicit Dependencies | `AppState` built in `app::build_state`; config validated at startup | PASS |
| IV. Type-Safe Errors | `AppError` → problem renderer; opaque 500s | PASS |
| V. Tested Behaviour | Unit + integration tests per endpoint; fmt/clippy/test gate | PASS |
| VI. Operational Readiness | Health, X-Trace-Id, JSON logs, OTLP traces, graceful shutdown, healthcheck sub-command | PASS |

Post-design re-check: PASS (no violations; Complexity Tracking empty).

## Project Structure

### Documentation (this feature)

```text
specs/001-rust-api-migration/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── http-api.md
│   └── platform.md
└── tasks.md
```

### Source Code (repository root)

```text
Cargo.toml  build.rs  rust-toolchain.toml  Dockerfile  compose.yaml  .env.example  README.md
proto/billing.proto
migrations/V1__create_subscriptions.sql … V6__s2s_outbox_and_payment_reference.sql
src/
├── main.rs                 # binary `subscription-api` (+ `healthcheck` sub-command)
├── bin/migrator.rs         # binary `migrator`
├── lib.rs
├── app.rs                  # router, middleware stack, state construction, serve
├── config.rs               # env-based settings, Npgsql/StackExchange connection-string parsing
├── state.rs                # AppState
├── error.rs                # AppError, Problem, problem rendering
├── telemetry.rs            # tracing subscriber, OTLP exporter, propagation helpers
├── openapi.rs              # utoipa document + Scalar
├── health.rs               # /health endpoints + healthcheck probe
├── modules/
│   ├── subscriptions/{mod,routes,handlers,model,dto,entity,store,cache,cursor}.rs
│   ├── invoices/{mod,routes,handlers,model,dto,entity,store}.rs
│   └── plans/{mod,routes,handlers,model,dto,entity,store}.rs
├── infrastructure/
│   ├── database.rs         # pool, transactions, outbox
│   ├── cache.rs            # Redis / in-process distributed cache
│   ├── migrations.rs       # embedded migrations, journal, advisory lock
│   └── billing.rs          # BillingGateway trait, gRPC + unconfigured impls
├── middleware/
│   ├── correlation.rs      # X-Trace-Id + request span
│   ├── problem.rs          # renders Problem responses (instance, timestamp, traceId)
│   └── auth.rs             # OIDC bearer validation + admin rule
└── shared/
    ├── json.rs             # JSON body extractor (415/400 rules, case-insensitive names)
    ├── path.rs             # UUID path extractor (400 malformed-request)
    ├── time.rs             # .NET-compatible UTC timestamp formatting, month arithmetic
    └── validation.rs       # ValidationErrors
tests/api/                  # integration tests (single binary)
```

**Structure Decision**: single crate, feature-based modules as in the reference architecture doc;
a Cargo workspace is not justified for 17 endpoints (constitution II).

## Complexity Tracking

No violations.
