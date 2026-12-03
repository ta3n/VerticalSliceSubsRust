# Subscription Management API (Rust)

A Rust port of the Subscription API and schema migrator of
[VerticalSliceSubsDotNetAOT](../VerticalSliceSubsDotNetAOT). It is a **drop-in replacement**: same HTTP routes and
JSON, same RFC 9457 problems, same PostgreSQL schema and migration journal, same outbox rows, same Redis cache
layout and the same configuration keys. Billing, Payments, Relay, Reporting, the web app and the Aspire AppHost
stay in .NET and talk to this service exactly as they talked to the .NET one.

Stack: Axum 0.8 · Tokio · SeaORM 2 on SQLx 0.9 (PostgreSQL) · redis-rs (+ moka fallback) · tonic 0.14 (Billing gRPC) ·
jsonwebtoken (OIDC bearer auth) · utoipa + Scalar · tracing + OpenTelemetry.

The specification, plan and tasks this was built from are in [specs/001-rust-api-migration](specs/001-rust-api-migration)
(Spec Kit); the full HTTP contract is in [contracts/http-api.md](specs/001-rust-api-migration/contracts/http-api.md).

## Architecture

Feature modules (vertical slices) on top of a small shared infrastructure, wired explicitly in one composition root.

```
src/
├── main.rs                 # subscription-api: config → telemetry → state → router → serve (+ `healthcheck`)
├── bin/migrator.rs         # migrator: applies migrations/V*.sql (exit 0 ok, 1 failed, 2 no connection string)
├── app.rs                  # composition root: build_state, router + middleware order, graceful shutdown
├── config.rs               # .NET-style env keys, Npgsql / StackExchange.Redis connection strings
├── state.rs                # AppState: PgPool, cache, Billing client, outbox flag
├── error.rs                # Problem (RFC 9457) and AppError → IntoResponse
├── health.rs               # /health/live, /health/ready, /health
├── openapi.rs              # /openapi/v1.json + /scalar (only when OpenApi:Enabled)
├── telemetry.rs            # JSON logs, W3C trace context, OTLP export
├── middleware/             # correlation (X-Trace-Id, request span), problem rendering, auth
├── infrastructure/         # database pool, cache, migrations, outbox, Billing gRPC gateway
├── shared/                 # JSON/path extractors, validation, money, time formatting
└── modules/
    ├── subscriptions/      # routes · handlers · model (state machine) · dto · entity · store · cache · cursor
    ├── invoices/           # routes · handlers · model · dto · entity · store
    └── plans/              # routes · handlers · model · dto · entity · store
```

Each module keeps the reference layout: `routes` (paths) → `handlers` (HTTP + transaction) → `model` (rules,
state transitions) → `store` (SeaORM queries, entity ↔ model mapping) → `entity` (the table, one field per
column); `dto` holds the wire shapes and request validation. There are no repository traits or service interfaces
with a single implementation: the handlers call the store functions directly, on the connection or inside a
SeaORM transaction.

Data access uses SeaORM rather than hand-written SQL. The .NET service writes raw SQL only because EF Core does
not support Native AOT; Rust has no such constraint. The migrations stay versioned SQL files (applied by the
migrator with SQLx) because they are the schema contract shared with the .NET service.

Request pipeline, outermost first: **correlation** (honours or generates `X-Trace-Id`, opens the request span and
continues the caller's `traceparent`) → **problem** (writes `application/problem+json` with `instance`,
`timestamp`, `traceId` for every error) → **catch-panic** (500 `internal`) → **auth** (only when
`Auth:Authority` is set) → routes, with problem fallbacks for 404 and 405.

### .NET → Rust mapping

| .NET | Rust |
|---|---|
| Minimal API endpoints per feature folder | `modules/<feature>/{routes,handlers}.rs` |
| `ApiProblemException`, `ApiExceptionHandler`, status-code pages | `error::Problem`, `AppError`, `middleware::problem` |
| `ThrowOnBadRequest` binding errors | `shared::json::{Json, OptionalJson}`, `shared::path::{PathId, PathText}` |
| `NpgsqlDataSource` + hand-written SQL | `sea_orm::DatabaseConnection` over a lazy `sqlx::PgPool` (pool size from `Maximum Pool Size`); SeaORM entities per table |
| `IDistributedCache` (RedisCache / MemoryDistributedCache) | `infrastructure::cache::DistributedCache` (same hash layout) |
| `GrpcBillingGateway` + retry `ServiceConfig` | `infrastructure::billing::BillingGateway` (3 attempts on UNAVAILABLE, 2 s deadline) |
| `Outbox` | `infrastructure::outbox` (same table, types and payloads) |
| `AccessTokenAuth` (JwtBearer + fallback policy) | `middleware::auth` (OIDC discovery + JWKS) |
| `MapOpenApi` + Scalar | `openapi.rs` (utoipa + utoipa-scalar) |
| `SubscriptionManagement.Migrator` | `src/bin/migrator.rs` + `infrastructure::migrations` |
| `HealthProbe` (`healthcheck` argument) | `health::probe` |

## Run

Prerequisites: Rust (stable, see `rust-toolchain.toml`) and Docker (or Podman) for PostgreSQL, Redis and the tests.

```sh
docker compose up -d postgres redis          # backing services on localhost
cp .env.example .env                         # local settings (read at startup)
cargo run --bin migrator                     # create / upgrade the schema
cargo run                                    # API on http://localhost:8080, docs on /scalar
```

Full stack in containers (migrator runs once, then the API starts):

```sh
docker compose up -d --build                 # API on http://localhost:8080
docker compose down -v
```

## Configure

Environment variables use the .NET names (`__` for `:`), so the AppHost, compose files and Helm values of the .NET
service work unchanged. All are read at startup; an invalid value stops the process with exit code 1.

| Key | Default | Meaning |
|---|---|---|
| `ConnectionStrings__Postgres` | — (required) | Npgsql format (`Host=…;Database=…;Username=…;Password=…;Maximum Pool Size=…;Timeout=…`) or a `postgres://` URL |
| `ConnectionStrings__Redis` | in-process cache | StackExchange.Redis format (`host:port,password=…,ssl=true,connectTimeout=…`) or `redis://` URL |
| `Cache__SubscriptionTtl` | `00:05:00` | Time-to-live of cached subscriptions (TimeSpan) |
| `Outbox__Enabled` | `false` | Write messages for the Relay (`InvoiceIssued`, `SubscriptionCanceled`) |
| `Billing__GrpcAddress` | off | Billing gRPC endpoint (`http://host:port`); renewals return 503 without it |
| `OpenApi__Enabled` | `false` | Serve `/openapi/v1.json` and `/scalar` |
| `Auth__Authority` | off | OIDC issuer URL; enables bearer authentication |
| `Auth__Audience` | — (required with `Auth__Authority`) | Required `aud` of access tokens; startup fails without it |
| `Auth__RequireHttpsMetadata` | `true` | Reject an `http://` authority |
| `ASPNETCORE_URLS` / `ASPNETCORE_HTTP_PORTS` | `:8080` | Listening address |
| `RUST_LOG` / `Logging__LogLevel__Default` | `info` | Log level of the JSON logs |
| `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`, `OTEL_*` | off | Export traces over OTLP/gRPC |

With authentication on, every request needs a valid token except `/health*` and (when enabled) the API
description; requests other than GET/HEAD/OPTIONS and the search also need the `admin` role in the `roles` claim.

## Test

```sh
cargo test                                   # unit tests + HTTP tests (needs Docker)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The HTTP tests in `tests/api/` port the .NET integration suite. They start one PostgreSQL 17 and one Redis 7
container (Testcontainers) for the run, migrate once with the real migrator, build the app in-process per test and
drive it with `tower::ServiceExt::oneshot`. Billing is a real tonic server per test, and authentication runs against
an in-process OIDC provider (`tests/api/fixtures/oidc-signing-key.pem` is a throwaway test key). Tests run one at a
time because they share the database. Containers are removed when the test process exits.

### Load tests

`loadtest/` holds k6 tests that load the running API and verify every response: `smoke` (every route and error
contract), `load` (six user flows; profiles `load`, `stress`, `spike`, `soak`), `contention` (same-row races) and
`pagination` (keyset paging under concurrent writes). Each run writes an HTML report, the k6 time-series
dashboard, Markdown, JUnit XML and container CPU/memory samples to `loadtest/reports/`. See
[loadtest/README.md](loadtest/README.md).

```sh
docker compose up -d --build
loadtest/run.sh smoke && loadtest/run.sh load
```

## Deploy

`Dockerfile` builds both binaries in one release build and ships each on `gcr.io/distroless/cc-debian12:nonroot`
(no shell, non-root):

```sh
docker build --target api      -t subscription-management-rs:latest .
docker build --target migrator -t subscription-management-rs-migrator:latest .
```

Run the migrator image as a one-shot job (init container / pre-deploy hook) before the API. The API image's
`HEALTHCHECK` runs `subscription-api healthcheck` (GET `/health/live`); use `/health/live` for liveness and
`/health/ready` (database only) for readiness. SIGTERM triggers a graceful shutdown.
