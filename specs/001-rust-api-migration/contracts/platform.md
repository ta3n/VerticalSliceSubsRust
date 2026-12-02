# Platform contract

## Configuration (environment, case-insensitive names)

| Key | Default | Meaning |
|---|---|---|
| `ConnectionStrings__Postgres` | — (required) | Npgsql key/value string or `postgres://` URL |
| `ConnectionStrings__Redis` | empty → in-process cache | StackExchange.Redis string or `redis://` URL |
| `Cache__SubscriptionTtl` | `00:05:00` | TimeSpan, must be positive |
| `Outbox__Enabled` | `false` | write outbox rows (needs the Relay) |
| `Billing__GrpcAddress` | empty → 503 billing-not-configured | `http://host:port` |
| `OpenApi__Enabled` | `false` | `/openapi/v1.json` and `/scalar` |
| `Auth__Authority`, `Auth__Audience`, `Auth__RequireHttpsMetadata` | off, —, `true` | OIDC bearer auth |
| `ASPNETCORE_URLS` / `ASPNETCORE_HTTP_PORTS` | `0.0.0.0:8080` | listen address |
| `RUST_LOG` / `Logging__LogLevel__Default` | `info` | log filter |
| `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` | off, `subscription-management` | OTLP/gRPC traces |

## Health

`GET /health/live` (no checks), `/health/ready` (database), `/health` (database + cache):
`200 {"status":"UP"}` or `503 {"status":"DOWN"}`. Always anonymous, not traced.

## Correlation

`X-Trace-Id` request header honoured when 1–128 chars, all in `0x21..0x7E`; otherwise a UUID is
generated. Echoed on every response and present as `traceId` in problems and logs.

## Binaries

- `subscription-api` — the service; `subscription-api healthcheck [url]` exits 0 if
  `GET url` (default `http://127.0.0.1:{first ASPNETCORE_HTTP_PORTS or 8080}/health/live`) is 2xx
  within 3 s, otherwise 1.
- `migrator [connection-string]` (or `ConnectionStrings__Postgres`) — exit 0 ok, 1 failure, 2 no
  connection string.

## Cache entry (Redis)

Key `subs:subscriptions:{id}`; hash fields `absexp` (absolute expiry in .NET ticks), `sldexp` (`-1`),
`data` (Subscription JSON); key TTL = `Cache__SubscriptionTtl`.

## gRPC (client)

`billing.v1.BillingService/GetRenewalQuote`, `/GetRenewal` (see `proto/billing.proto`); decimals as
invariant strings, dates `yyyy-MM-dd`.
