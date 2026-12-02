# Feature Specification: Subscription API migration to Rust

**Feature Branch**: `001-rust-api-migration`

**Created**: 2026-12-02

**Status**: Draft

**Input**: User description: "Chuyển đổi VerticalSliceSubsDotNetAOT sang Rust (Axum + Tokio + SQLx,
feature-based modules), source code ở repository hiện tại; tự ra quyết định."

## Scope decision

The source repository is a multi-service system. This feature migrates the **Subscription API**
(the Native AOT service, `src/SubscriptionManagement.Api`) and its **schema migrator**
(`src/SubscriptionManagement.Migrator`). The Billing, Payments, Relay and Reporting services, the
React frontend, the Aspire AppHost and the Kubernetes platform stay in the .NET repository; they keep
working because the migrated API keeps the same HTTP contract, database schema, outbox rows, cache
entries and configuration keys.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Manage the subscription lifecycle (Priority: P1)

An operator (through the admin UI or any HTTP client) creates a subscription, reads it, pauses and
resumes it, renews it manually (which issues an invoice) and cancels it, exactly as with the
existing API.

**Why this priority**: It is the core of the product; without it nothing else has data.

**Independent Test**: Against an empty database, `POST /subscriptions` then `GET`, `pause`,
`resume`, `renew`, `DELETE` and compare status codes and bodies with the documented contract.

**Acceptance Scenarios**:

1. **Given** a valid body, **When** `POST /subscriptions`, **Then** 201 with `Location:
   /subscriptions/{id}` and a body of exactly six fields (`id`, `serviceName`, `price`, `startDate`,
   `trialEndsAt`, `status` = 1).
2. **Given** an active subscription, **When** `POST /subscriptions/{id}/pause`, **Then** 200 with
   `status` = 3; a second pause is 409 `invalid-subscription-transition`.
3. **Given** an active subscription, **When** `POST /subscriptions/{id}/renew`, **Then** 200 with
   `{subscription, invoice}`; the invoice covers the month after the current period, is `OPEN`
   (`status` 1) and bills the price in USD rounded to 4 decimals.
4. **Given** a subscription, **When** `DELETE /subscriptions/{id}` twice, **Then** 204, then 400
   `subscription-already-canceled` with `detail` and legacy `error` = "Subscription already
   canceled."; twelve concurrent cancels yield exactly one 204.
5. **Given** an invalid body, **When** created, **Then** 400 `validation` with an `errors` map
   naming each failing field (`serviceName`, `price`, `startDate`, `trialEndsAt`).

---

### User Story 2 - Search subscriptions with keyset pagination (Priority: P1)

An operator lists subscriptions newest first (by start date, then id), optionally filtered by
status, page by page with an opaque cursor.

**Why this priority**: The admin UI's main screen depends on it.

**Independent Test**: Create 25 subscriptions, page with `limit` 10 and follow `nextCursor` until
null; every subscription appears exactly once and in order.

**Acceptance Scenarios**:

1. **Given** no body, **When** `POST /subscriptions/search`, **Then** the first 20 items.
2. **Given** `limit` outside 1..100, **Then** the default 20 is used (no error).
3. **Given** an unknown status or a corrupted cursor, **Then** 400 `invalid-subscription-status` /
   `invalid-cursor`.

---

### User Story 3 - Plan catalog (Priority: P2)

An operator lists active plans, reads one by code and adds a plan.

**Independent Test**: `GET /plans` returns the three seeded plans ordered by code; `POST /plans`
creates one (201, `Location: /plans/{code}`); a repeat is 409 `plan-already-exists`.

**Acceptance Scenarios**:

1. **Given** an unknown or inactive code, **When** `GET /plans/{code}`, **Then** 404
   `plan-not-found` with `planCode`.
2. **Given** an invalid body, **Then** 400 `validation` naming `code`, `name`, `amount`,
   `currency`, `interval` or `trialDays`.

---

### User Story 4 - Invoices: read, pay, settle, void (Priority: P2)

An operator reads an invoice or a subscription's invoices and pays one manually. The Relay service
settles an invoice with a payment id and voids it as compensation.

**Independent Test**: Renew a subscription, then pay, settle (repeat), void the resulting invoices
and check every status code and body.

**Acceptance Scenarios**:

1. **Given** an open invoice, **When** paid, **Then** 200 with `status` 2, `statusLabel` `PAID`
   and `paidAt`; paying again is 409 `invoice-not-payable`.
2. **Given** an open invoice, **When** settled twice with the same `paymentId`, **Then** both are
   200 and the second changes nothing; a different payment id is 409.
3. **Given** a paid invoice, **When** voided, **Then** 409 `invoice-not-voidable`; voiding a void
   invoice is a no-op 200.
4. **Given** an unknown subscription, **When** listing its invoices, **Then** 404
   `subscription-not-found` (not an empty list).
5. **Given** a settle on a canceled subscription's open invoice with the outbox enabled, **Then** a
   `SubscriptionCanceled` outbox row is written in the same transaction.

---

### User Story 5 - Automated renewal through Billing (Priority: P3)

`POST /subscriptions/{id}/renewals` asks Billing for a quote (price plus tax), issues the invoice
for the quoted total and writes an `InvoiceIssued` outbox row in the same transaction; `GET
/invoices/{id}/renewal` reports the saga state from Billing.

**Independent Test**: With a stub Billing gRPC server and the outbox enabled, start a renewal and
check the 202, the `Location: /invoices/{id}/renewal` header, the invoice amount and the outbox row.

**Acceptance Scenarios**:

1. **Given** Billing or the outbox is not configured, **Then** 503 `billing-not-configured`.
2. **Given** Billing is unreachable or times out (2 s for all attempts), **Then** 503
   `quote-unavailable` (renewal) or `billing-unavailable` (status).
3. **Given** Billing has no saga for the invoice, **Then** 404 `renewal-not-found` with
   `invoiceId`.

---

### User Story 6 - Platform behaviour (Priority: P1)

Operators and the deployment platform rely on health probes, correlation ids, uniform problem
responses, optional authentication, caching, API documentation and schema migrations.

**Acceptance Scenarios**:

1. `/health/live` is always `{"status":"UP"}`; `/health/ready` checks only the database;
   `/health` also checks the cache and is 503 `{"status":"DOWN"}` when either is down.
2. An inbound `X-Trace-Id` that is 1–128 printable non-space ASCII characters is echoed on the
   response and in every problem's `traceId`; otherwise a new UUID is generated.
3. Unknown routes are 404 `not-found`, wrong methods 405 `method-not-allowed`, non-JSON bodies 415
   `unsupported-media-type`, malformed ids/bodies 400 `malformed-request`, unexpected failures an
   opaque 500 `internal`.
4. With an authority configured, every endpoint except health and API docs needs a valid bearer
   token (401); non-read methods need the `admin` role (403), except the read-only search.
5. Subscription reads are cached for `Cache:SubscriptionTtl` (default 5 minutes); writes refresh
   or evict the entry; a cache outage degrades to database reads without failing requests.
6. The migrator applies `V{n}__*.sql` in version order once each, records checksums in
   `schema_migrations`, refuses to run when an applied migration changed, and is safe to run
   concurrently.

### Edge Cases

- Prices from 1e-28 up to (but excluding) 1e28 round-trip exactly; larger prices are a validation
  error.
- Hostile text (SQL fragments) is stored and returned verbatim.
- `trialEndsAt` equal to or before `startDate` is rejected; a trial becomes the first billing
  period, otherwise the first period is one month.
- Month arithmetic clamps to the last day of the month (Jan 31 + 1 month = Feb 28/29).
- A client that disconnects mid-request gets no response and is not logged as an error.
- Overlapping state changes on the same subscription or invoice serialise via row locks.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: The system MUST expose the 17 business endpoints of the source API with identical
  routes, methods, status codes, headers and JSON bodies.
- **FR-002**: The system MUST render every error as an RFC 9457 problem with the source API's slugs,
  titles, details and extension members.
- **FR-003**: The system MUST use the existing PostgreSQL schema unchanged and ship the same six
  migrations with an equivalent, checksum-verified journal compatible with databases already
  migrated by the .NET migrator.
- **FR-004**: The system MUST write outbox rows (`InvoiceIssued`, `SubscriptionCanceled`) in the
  same transaction as the business change, only when the outbox is enabled, with camelCase JSON
  payloads and the W3C `traceparent` of the request when tracing is active.
- **FR-005**: The system MUST call Billing over the existing gRPC contract (`billing.v1`), retrying
  only `UNAVAILABLE` up to 3 attempts within a 2-second overall deadline.
- **FR-006**: The system MUST cache subscription views in Redis (or in-process when Redis is not
  configured) using the same key and entry layout as the source API.
- **FR-007**: The system MUST accept the source API's configuration keys and connection-string
  formats.
- **FR-008**: The system MUST validate bearer tokens against the configured OpenID Connect
  authority (issuer, audience, signature via JWKS) and enforce the read/admin rule.
- **FR-009**: The system MUST expose `/openapi/v1.json` and `/scalar` only when `OpenApi:Enabled`
  is true.
- **FR-010**: The binary MUST support a `healthcheck [url]` sub-command that exits 0 when the
  liveness probe answers 2xx within 3 seconds, else 1.
- **FR-011**: The system MUST shut down gracefully on SIGINT/SIGTERM, finishing in-flight requests.

### Key Entities

- **Subscription**: id, service name, price, start date, optional trial end, status
  (ACTIVE=1, CANCELED=2, PAUSED=3) and internal current billing period.
- **Invoice**: id, subscription, amount (4 decimals), currency, period, status (OPEN=1, PAID=2,
  VOID=3), issued/paid timestamps, optional settling payment id.
- **Plan**: code, name, amount, currency, interval (MONTH/YEAR), trial days, active flag.
- **Outbox message**: type, JSON payload, traceparent, occurrence time.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Every acceptance scenario above passes as an automated test against real PostgreSQL
  and Redis.
- **SC-002**: The existing admin UI and the k6 `smoke` scenario work against the Rust API without
  changes.
- **SC-003**: The container image is under 50 MB and the service is ready to serve within 1 second
  of start on a developer machine.
- **SC-004**: A database migrated by the .NET migrator is accepted by the Rust migrator with zero
  migrations re-applied, and vice versa.

## Assumptions

- PostgreSQL 17 and Redis 7, as in the source deployment.
- Problem `timestamp` and invoice timestamps are UTC ISO 8601; fractional-second digits may differ
  in trailing zeros from .NET output while denoting the same instant.
- Numeric JSON values keep their decimal scale where the source does (e.g. invoice amounts carry 4
  decimals); subscription prices are returned without trailing zeros.
- Metrics export (the .NET runtime/Kestrel dashboards) is not reproduced; traces and logs are.
