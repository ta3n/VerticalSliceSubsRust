# Research & Decisions

Each decision: **Decision** / Rationale / Alternatives considered.

## R1 Scope
**Decision**: migrate the Subscription API and the migrator only.
Rationale: they are the Native AOT part the repository is named after; the other four services talk
to the API through stable contracts (HTTP, outbox table, gRPC) and can move later one by one.
Alternatives: port all five services at once (months of work, big-bang risk).

## R2 Architecture
**Decision**: one crate, feature-based modules (`modules/subscriptions|invoices|plans`), handlers as
free functions, a `*Store` per table with hand-written SQL, domain types with methods for the state
machines. Rationale: mirrors the .NET vertical slices, matches the reference doc's default; no
mediator/generic repository. Alternatives: multi-crate clean-architecture workspace (overhead for
17 endpoints).

## R3 Data access
**Decision** (amended 2026-12-03): SeaORM 2.0 over SQLx 0.9. One entity per table
(`modules/<feature>/entity.rs`, `infrastructure::outbox::entity`) and one store per feature that maps
entities to domain models; the domain models stay free of persistence concerns. The .NET service writes
raw SQL only because EF Core does not support Native AOT; that constraint does not exist in Rust.
`DatabaseConnection` wraps a `PgPool` created with `connect_lazy_with` (start without the database;
readiness reports it). Row locks use `lock_exclusive()` (`FOR UPDATE`); the plan insert uses
`ON CONFLICT DO NOTHING`; search filters are a `Condition` tree. Prices are read with
`trim_scale(price)` (a custom select expression) because `NUMERIC(57,28)` values carry 28 decimals,
which overflow the 96-bit decimal mantissa for large integers; amounts (`NUMERIC(20,4)`) are read as
stored. Updates use `update_many().set(..)` without `RETURNING` for the same reason. Status columns
stay `String` in the entities and are converted by the domain enums (`as_db`/`from_db`), so each
database literal is defined once. Migrations stay versioned SQL files applied with SQLx: they are the
schema contract and journal shared with .NET, so SeaORM's schema migrations are not used.
Alternatives: hand-written SQLx queries (the first implementation: more mapping code); Diesel (sync
core, `diesel-async` adds a second pool model); compile-time `query!` macros (need a live DB or an
offline cache at build time).

## R4 Money and JSON numbers
**Decision**: `rust_decimal` with serde_json `arbitrary_precision` so `0.0000000000000000000000000001`
and 28-digit integers round-trip exactly and decimals are written as JSON numbers. Invoice and plan
amounts are rounded half away from zero to 4 decimals (as PostgreSQL stores them) and returned with
scale 4; subscription prices are normalised (no trailing zeros). Alternatives: f64 (lossy),
strings (contract change).

## R5 JSON binding rules
**Decision**: own `Json<T>` extractor replicating ASP.NET minimal-API rules: empty optional body →
`None`; non-JSON content type (`application/json` or `*/*+json` accepted) → 415; empty required
body or parse error → 400 `malformed-request`; top-level property names matched case-insensitively
(request DTOs use lowercase serde names after key folding). Path ids use a UUID extractor that maps
failures to 400 `malformed-request`.

## R6 Problem responses
**Decision**: handlers return `AppError`; `IntoResponse` stores a `Problem` in the response
extensions; the `problem` middleware, which knows the request path and trace id, writes the RFC 9457
body. 404/405 fallbacks and auth failures produce `Problem`s too. Panics are caught (tower-http
`CatchPanicLayer`) and rendered as 500 `internal`.

## R7 Cache
**Decision**: `DistributedCache` enum: Redis (`redis` 1.x `ConnectionManager`, created lazily on
first use, 1 s response timeout) or in-process `moka` with the configured TTL. Redis entries use the
`Microsoft.Extensions.Caching.StackExchangeRedis` layout: key `subs:subscriptions:{id}`, a hash with
`absexp` (.NET ticks), `sldexp` = -1 and `data` (JSON), plus `EXPIRE`. Failures are logged and
treated as misses. Post-commit cache writes run in a spawned task so a disconnecting client cannot
leave a stale entry. When that refresh fails (a load test that overloaded the service produced 592 failed
evictions: canceled subscriptions read as active until the TTL), the subscription is marked pending
(this instance reads it from the database, bypassing the cache) and the eviction is retried in the
background with backoff (0.25 s doubling to 5 s) until it succeeds or one TTL has passed; the
response waits only for the first attempt. Only evictions are retried, since a late eviction costs
one miss while a late write could overwrite a newer state.
A circuit breaker guards every Redis call: 3 consecutive failures open it for 5 s, during which
calls fail at once (a miss, logged at debug); then one probe call decides (success closes it, failure
reopens it; a probe still running after the call timeout is presumed lost). A 3 s `docker pause` of
Redis under the spike load test had pushed read p99 to 2 s and dropped 2,218 iterations because
every request waited for the timeouts. Alternatives: plain `SET` (breaks mixed .NET/Rust
deployments); retrying the write itself (can reorder with a later change); a shorter call timeout
alone (still paid by every request during an outage).

## R8 Billing gRPC
**Decision**: tonic 0.14 + prost generated from the unchanged `billing.proto` (protoc from
`protoc-bin-vendored`, so builds need no system protoc). Channel `connect_lazy`; a 2 s overall
deadline; retry only `UNAVAILABLE`, max 3 attempts, exponential backoff 100 ms ×2 capped at 1 s with
jitter (gRPC retry semantics). W3C `traceparent` injected into metadata. Only `http://` addresses
(in-cluster h2c), validated at startup. `BillingGateway` is an enum of `Grpc` / `Unconfigured`.

## R9 Authentication
**Decision**: `jsonwebtoken` validation of RS/ES/PS-signed bearer tokens; OIDC discovery
(`{authority}/.well-known/openid-configuration` → `jwks_uri`) fetched lazily with `reqwest`, keys
cached and refreshed on an unknown `kid` (at most every 30 s). Checks: issuer = discovery issuer,
audience = `Auth:Audience` (required with `Auth:Authority`; startup fails without it — .NET would reject every token instead), `exp`/`nbf` with 5 min skew (ASP.NET default). Roles from the
`roles` claim (string or array). `Auth:RequireHttpsMetadata` (default true) rejects an `http://`
authority at startup. Anonymous: `/health*`, `/openapi/v1.json`, `/scalar`. Read-only POST:
`/subscriptions/search`. 401/403 render as problem `http-error`; 401 carries `WWW-Authenticate`.

## R10 Configuration
**Decision**: environment variables with the .NET names, matched case-insensitively
(`ConnectionStrings__Postgres` …), optional `.env` via `dotenvy`. Npgsql key/value connection strings
(`Host`, `Port`, `Database`, `Username`/`User ID`, `Password`, `SSL Mode`, `Maximum Pool Size`,
`Minimum Pool Size`, `Timeout`) and `postgres://` URLs are both accepted; StackExchange.Redis strings
(`host:port,password=…,ssl=true,defaultDatabase=n,user=…`) and `redis://` URLs too. TimeSpan values
use `[d.]hh:mm:ss[.fffffff]`. Listen address: `ASPNETCORE_URLS` (first `http://` URL), else
`ASPNETCORE_HTTP_PORTS` (first port, all interfaces), else `0.0.0.0:8080`. Log level: `RUST_LOG`,
else `Logging__LogLevel__Default` mapped to tracing levels, else `info`.

## R11 Observability
**Decision**: `tracing` JSON logs to stdout (request span carries `traceId`); OTLP/gRPC trace export
when `OTEL_EXPORTER_OTLP_ENDPOINT` is set (`OTEL_SERVICE_NAME` default `subscription-management`);
incoming `traceparent` continues the caller's trace; `/health*` requests are not traced. Metrics and
OTLP log export are not reproduced (documented gap).

## R12 Migrator
**Decision**: migrations embedded with `include_str!`, byte-identical copies of the .NET files;
journal `schema_migrations(version, description, checksum CHAR(64), applied_at)` with SHA-256 of the
LF-normalised SQL; session advisory lock `727274001`; one transaction per script that also creates
the journal table if needed and inserts the row; a changed checksum aborts with
"Migration V{n} ({description}) was modified after it was applied.". Multi-statement scripts run with
`sqlx::raw_sql`. Exit codes 0 success, 1 failure, 2 missing connection string.

## R13 Packaging
**Decision**: multi-stage Dockerfile (`rust` builder with cargo cache mounts → `gcr.io/distroless/cc-debian12:nonroot`),
targets `api` and `migrator`; HEALTHCHECK uses `subscription-api healthcheck`. compose.yaml mirrors
the source (postgres, redis, migrator, api on 8080).

## R14 Testing
**Decision**: one integration binary `tests/api/main.rs`; PostgreSQL and Redis containers started
once with the testcontainers sync runner (reaped by Ryuk), migrated once; each test builds its own
router/pool and calls it with `tower::ServiceExt::oneshot`. Billing and OIDC are in-process stubs on
ephemeral ports. Alternatives: docker-compose-managed services (manual setup, shared state).
