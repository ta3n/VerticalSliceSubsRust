# Quickstart & validation

## Prerequisites

Rust stable (see `rust-toolchain.toml`), Docker (tests and compose).

## Automated validation

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test            # unit + integration (starts PostgreSQL and Redis containers)
```

Expected: all tests pass; integration tests cover every acceptance scenario in `spec.md`.

## Run locally

```bash
docker compose up -d postgres redis
export ConnectionStrings__Postgres="Host=localhost;Database=subscriptions;Username=subs;Password=subs-dev-only"
export ConnectionStrings__Redis="localhost:6379" OpenApi__Enabled=true ASPNETCORE_HTTP_PORTS=5127
cargo run --bin migrator
cargo run --bin subscription-api
```

Smoke checks:

```bash
curl -s localhost:5127/health/ready                       # {"status":"UP"}
curl -s localhost:5127/plans                              # three seeded plans
curl -si -X POST localhost:5127/subscriptions -H 'content-type: application/json' \
  -d '{"serviceName":"Netflix","price":99000,"startDate":"2026-09-05"}'   # 201 + Location
open http://localhost:5127/scalar
```

## Full stack

```bash
docker compose up -d --build     # API on http://localhost:8080
```

## Compatibility checks (SC-002, SC-004)

- Point the .NET repo's frontend (`API_PROXY_TARGET=http://localhost:8080 npm run dev`) or k6 smoke
  scenario at the Rust API.
- Run the .NET migrator against a database migrated by `migrator` (and vice versa): both report 0
  migrations applied.
