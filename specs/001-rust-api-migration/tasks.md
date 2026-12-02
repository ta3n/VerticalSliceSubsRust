# Tasks: Subscription API migration to Rust

**Input**: `specs/001-rust-api-migration/` (plan.md, spec.md, research.md, data-model.md, contracts/)

**Tests**: requested (constitution V, spec SC-001): unit tests next to the code, integration tests
in `tests/api/`.

## Phase 1: Setup

- [x] T001 Create crate manifest with both binaries and pinned dependencies in Cargo.toml, rust-toolchain.toml, .gitignore
- [x] T002 [P] Copy migrations V1..V6 byte-identical from the .NET repo into migrations/
- [x] T003 [P] Copy billing.proto into proto/billing.proto and generate client+server code in build.rs (vendored protoc)
- [x] T004 [P] Add .env.example, compose.yaml, Dockerfile (targets api, migrator; distroless nonroot)

## Phase 2: Foundational (blocks every story)

- [x] T005 Configuration from environment (case-insensitive keys, Npgsql/StackExchange connection strings, TimeSpan, listen address) in src/config.rs
- [x] T006 [P] AppError + Problem (slug, title, detail, extensions, errors) and IntoResponse in src/error.rs
- [x] T007 [P] ValidationErrors (`must not be blank`, `size must be between 0 and {max}`) in src/shared/validation.rs
- [x] T008 [P] JSON body extractor (415 / 400 malformed-request / case-insensitive keys) in src/shared/json.rs and UUID path extractor in src/shared/path.rs
- [x] T009 [P] .NET-compatible UTC timestamp serialization, month arithmetic and money rounding in src/shared/time.rs and src/shared/money.rs
- [x] T010 Database pool (lazy), transaction helper, outbox enqueue with traceparent, SQLSTATE 22003 → value-out-of-range in src/infrastructure/database.rs
- [x] T011 Distributed cache (Redis hash layout with absexp/sldexp/data + EXPIRE, moka fallback, failures = miss) in src/infrastructure/cache.rs
- [x] T012 Correlation middleware (X-Trace-Id rules, request span) in src/middleware/correlation.rs and problem renderer (instance, timestamp, traceId; 404/405 fallbacks) in src/middleware/problem.rs
- [x] T013 Telemetry (JSON logs, log level mapping, OTLP traces, traceparent extract/inject) in src/telemetry.rs
- [x] T014 AppState, router assembly, middleware order, graceful shutdown in src/state.rs, src/app.rs, src/main.rs
- [x] T015 Health endpoints and `healthcheck` sub-command in src/health.rs
- [x] T016 Migrator: embedded migrations, SHA-256 journal, advisory lock 727274001, per-script transaction in src/infrastructure/migrations.rs and src/bin/migrator.rs
- [x] T017 Integration test harness: shared PostgreSQL/Redis containers, migrated once, TestApp with oneshot helpers in tests/api/main.rs and tests/api/support.rs

**Checkpoint**: service boots, health and error contract work.

## Phase 3: User Story 1 – Subscription lifecycle (P1) 🎯 MVP

- [x] T018 [P] [US1] Subscription model + status mapping (ACTIVE=1, CANCELED=2, PAUSED=3) + state machine with unit tests in src/modules/subscriptions/model.rs
- [x] T019 [P] [US1] SubscriptionResponse/CreateSubscription DTOs; validation: serviceName "not blank, ≤ 100", price "> 0 and < 10^28", startDate required, trialEndsAt "> startDate" in src/modules/subscriptions/dto.rs
- [x] T020 [US1] SubscriptionStore (insert, find, find for update, exists, save state, search) in src/modules/subscriptions/store.rs
- [x] T021 [US1] SubscriptionCache (key subscriptions:{id}, TTL, after-commit refresh/evict) in src/modules/subscriptions/cache.rs
- [x] T022 [US1] Handlers create/get/cancel/pause/resume/renew (+ cancel outbox SubscriptionCanceled) in src/modules/subscriptions/handlers.rs and routes.rs
- [x] T023 [US1] Invoice model/store pieces needed by renew in src/modules/invoices/
- [x] T024 [US1] Integration tests: create/get/validation/malformed/415/404/cancel/concurrent cancel/lifecycle/cache in tests/api/subscriptions.rs, tests/api/lifecycle.rs and tests/api/platform.rs

## Phase 4: User Story 2 – Search (P1)

- [x] T025 [P] [US2] Cursor encode/decode (base64url "yyyy-MM-dd|id") with unit tests in src/modules/subscriptions/cursor.rs
- [x] T026 [US2] Search handler (default 20, max 100, limit+1 probe, status filter) in src/modules/subscriptions/handlers.rs
- [x] T027 [US2] Integration tests: paging completeness/order, filter, invalid status/cursor, empty body in tests/api/search.rs

## Phase 5: User Story 3 – Plans (P2)

- [x] T028 [P] [US3] Plan model/DTO/validation: code "≤ 64", name "≤ 200", amount "≥ 0", currency "exactly 3", interval "MONTH or YEAR", trialDays "0..365" in src/modules/plans/
- [x] T029 [US3] PlanStore (insert ON CONFLICT DO NOTHING, find active, list active by code) + handlers/routes in src/modules/plans/
- [x] T030 [US3] Integration tests in tests/api/plans.rs

## Phase 6: User Story 4 – Invoices (P2)

- [x] T031 [P] [US4] Invoice state machine (pay, settle idempotent, void) with unit tests in src/modules/invoices/model.rs
- [x] T032 [US4] Handlers get/list-by-subscription/pay/settle(+outbox)/void in src/modules/invoices/handlers.rs and routes.rs
- [x] T033 [US4] Integration tests incl. settle-after-cancel outbox row in tests/api/invoices.rs

## Phase 7: User Story 5 – Automated renewal via Billing (P3)

- [x] T034 [US5] BillingGateway (gRPC with 2 s deadline, UNAVAILABLE retry ×3, traceparent metadata; Unconfigured) in src/infrastructure/billing.rs
- [x] T035 [US5] Start renewal (quote outside the transaction, InvoiceIssued outbox) and renewal status handlers
- [x] T036 [US5] Integration tests with an in-process stub Billing server in tests/api/renewals.rs and tests/api/billing.rs

## Phase 8: User Story 6 – Platform (P1)

- [x] T037 [US6] OIDC bearer authentication + admin rule + anonymous paths in src/middleware/auth.rs
- [x] T038 [US6] OpenAPI document + Scalar (only when enabled) in src/openapi.rs
- [x] T039 [US6] Integration tests: trace id, 404/405, health (incl. unreachable Redis), auth with in-process OIDC issuer, OpenAPI on/off, migrations idempotent/tamper/concurrent, schema columns, migrator exit codes in tests/api/platform.rs and tests/api/auth.rs

## Phase 9: Polish

- [x] T040 [P] README.md (architecture, .NET ↔ Rust mapping, run, configure, test, deploy)
- [x] T041 cargo fmt, clippy -D warnings, full test run; docker build of both targets and compose smoke test
- [x] T042 Mark tasks complete; commit

## Dependencies

Setup → Foundational → US1 → (US2, US3, US4 in any order) → US5 → US6 → Polish. US5 needs the
invoice model (US1/US4). Within a phase, [P] tasks touch different files.

## MVP

Phases 1–3 (lifecycle endpoints with the full error contract).
