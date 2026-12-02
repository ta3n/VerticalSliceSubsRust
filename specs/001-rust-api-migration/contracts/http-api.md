# HTTP API contract (unchanged from the .NET API)

JSON uses camelCase. Dates `yyyy-MM-dd`; timestamps UTC ISO 8601 with `Z`. Decimals are JSON
numbers.

| Method | Path | Success | Body | Errors |
|---|---|---|---|---|
| POST | /subscriptions | 201 `Location: /subscriptions/{id}` | Subscription | 400 validation / malformed-request, 415 |
| GET | /subscriptions/{id} | 200 | Subscription | 400 malformed-request, 404 subscription-not-found |
| DELETE | /subscriptions/{id} | 204 | — | 400 subscription-already-canceled, 404 |
| POST | /subscriptions/{id}/pause | 200 | Subscription | 404, 409 invalid-subscription-transition |
| POST | /subscriptions/{id}/resume | 200 | Subscription | 404, 409 |
| POST | /subscriptions/{id}/renew | 200 | `{subscription, invoice}` | 404, 409 |
| POST | /subscriptions/{id}/renewals | 202 `Location: /invoices/{invoiceId}/renewal` | `{subscription, invoice}` | 404, 409, 503 billing-not-configured / quote-unavailable |
| POST | /subscriptions/search | 200 | `{items: Subscription[], nextCursor}` | 400 invalid-subscription-status / invalid-cursor |
| GET | /subscriptions/{id}/invoices | 200 | `{items: Invoice[]}` (newest first) | 404 subscription-not-found |
| POST | /plans | 201 `Location: /plans/{code}` | Plan | 400 validation, 409 plan-already-exists |
| GET | /plans | 200 | `{items: Plan[]}` (active, by code) | — |
| GET | /plans/{code} | 200 | Plan | 404 plan-not-found |
| GET | /invoices/{id} | 200 | Invoice | 404 invoice-not-found |
| POST | /invoices/{id}/pay | 200 | Invoice | 404, 409 invoice-not-payable |
| GET | /invoices/{id}/renewal | 200 | RenewalStatus | 404 renewal-not-found, 503 billing-unavailable / billing-not-configured |
| POST | /invoices/{id}/settle | 200 | Invoice | 400 validation (paymentId), 404, 409 invoice-not-payable |
| POST | /invoices/{id}/void | 200 | Invoice | 404, 409 invoice-not-voidable |

## Schemas

- **Subscription**: `id, serviceName, price, startDate, trialEndsAt|null, status(1|2|3)` — exactly six fields.
- **CreateSubscription** (request): `serviceName, price, startDate, trialEndsAt?`.
- **Invoice**: `id, subscriptionId, amount, currency, periodStart, periodEnd, status(1|2|3), statusLabel, issuedAt, paidAt|null`.
- **Plan**: `code, name, amount, currency, interval("MONTH"|"YEAR"), trialDays, active`.
- **CreatePlan** (request): `code, name, amount, currency, interval, trialDays (default 0)`.
- **Search** (request, optional): `status?, limit? (1..100, default 20), cursor?`.
- **Settle** (request): `paymentId`.
- **RenewalStatus**: `invoiceId, paymentId|null, state, failureReason|null, updatedAt|null`.

## Problem (`application/problem+json`)

```json
{
  "type": "https://api.demo/errors/{slug}",
  "title": "…", "status": 404, "detail": "…",
  "instance": "/request/path", "timestamp": "2026-12-02T10:00:00.1234567Z", "traceId": "…",
  "<extension>": "…",
  "errors": { "field": ["message"] }
}
```

| Slug | Status | Title | Extensions |
|---|---|---|---|
| validation | 400 | One or more validation errors occurred. | errors |
| malformed-request | 400 | The request could not be understood. | — |
| value-out-of-range | 400 | A numeric value is out of range. | — |
| internal | 500 | An unexpected error occurred. | — (no detail) |
| not-found / method-not-allowed / unsupported-media-type / http-error | 404/405/415/other | Resource not found / Method not allowed / Unsupported media type / The request failed | — (no detail) |
| subscription-not-found | 404 | Subscription not found | subscriptionId |
| subscription-already-canceled | 400 | Subscription already canceled | error |
| invalid-subscription-transition | 409 | Invalid subscription state transition | from, to |
| invalid-cursor | 400 | Invalid pagination cursor | — |
| invalid-subscription-status | 400 | Invalid subscription status filter | — |
| invoice-not-found | 404 | Invoice not found | invoiceId |
| invoice-not-payable / invoice-not-voidable | 409 | Invoice is not payable / voidable | invoiceId, invoiceStatus |
| plan-not-found | 404 | Plan not found | planCode |
| plan-already-exists | 409 | Plan already exists | planCode |
| billing-not-configured / quote-unavailable / billing-unavailable | 503 | Billing is not configured / Renewal quote unavailable / Billing unavailable | — |
| renewal-not-found | 404 | Renewal not found | invoiceId |
