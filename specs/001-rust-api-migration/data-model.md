# Data Model

The schema is owned by `migrations/V1..V6` (unchanged from the .NET repository).

## Subscription (`subscriptions`)

| Field | Column | Type | Rules |
|---|---|---|---|
| id | id | UUID PK | generated v4 on create |
| serviceName | service_name | VARCHAR(100) | not blank, ≤ 100 chars |
| price | price | NUMERIC(57,28) | > 0 and < 10^28 |
| startDate | start_date | DATE | required |
| trialEndsAt | trial_ends_at | DATE NULL | > startDate when present |
| status | status | VARCHAR(16) | `ACTIVE`(1) / `CANCELED`(2) / `PAUSED`(3) |
| (internal) | current_period_start, current_period_end | DATE | first period = start → trial end or start + 1 month |

State machine:

```text
ACTIVE --pause--> PAUSED --resume--> ACTIVE
ACTIVE|PAUSED --cancel--> CANCELED   (cancel of CANCELED → 400 already-canceled)
ACTIVE --renew--> ACTIVE, period := [period_end, period_end + 1 month]
any other transition → 409 invalid-subscription-transition {from, to}
```

Month addition clamps to the end of month (.NET `DateOnly.AddMonths`).

## Invoice (`invoices`)

| Field | Column | Type | Rules |
|---|---|---|---|
| id | id | UUID PK | |
| subscriptionId | subscription_id | UUID | indexed |
| amount | amount | NUMERIC(20,4) | rounded half away from zero to 4 dp, ≥ 0 |
| currency | currency | VARCHAR(3) | `USD` for renewals |
| periodStart/End | period_start/end | DATE | |
| status / statusLabel | status | VARCHAR(8) | `OPEN`(1) / `PAID`(2) / `VOID`(3) |
| issuedAt / paidAt | issued_at / paid_at | TIMESTAMP (UTC) | microsecond precision |
| (internal) | payment_id | UUID NULL | set by settle |

Transitions: `pay` OPEN→PAID else 409 not-payable; `settle(p)` PAID with same p → no-op, OPEN→PAID(p)
else 409 not-payable; `void` PAID → 409 not-voidable, otherwise VOID (idempotent).

## Plan (`plans`)

code (PK, ≤ 64), name (≤ 200), amount NUMERIC(20,4) ≥ 0, currency (exactly 3), billing_interval
(`MONTH`/`YEAR`), trial_days (0..365), active. Seeded: `free`, `pro-monthly`, `pro-yearly`.

## Outbox message (`outbox_messages`)

id identity, type (`InvoiceIssued` | `SubscriptionCanceled`), payload TEXT (camelCase JSON),
traceparent VARCHAR(55) NULL, occurred_at TIMESTAMP (UTC `now()`).

- `InvoiceIssued {invoiceId, subscriptionId, amount, currency, periodStart, periodEnd}` — written by
  `POST /subscriptions/{id}/renewals`.
- `SubscriptionCanceled {subscriptionId, canceledOn}` — written by cancel when the subscription has a
  settled (payment-collected) invoice, and by settle when the subscription is already canceled and
  the invoice was open.

## Migration journal (`schema_migrations`)

version INTEGER PK, description VARCHAR(200), checksum CHAR(64) (SHA-256 hex of LF-normalised SQL),
applied_at TIMESTAMPTZ default now().
