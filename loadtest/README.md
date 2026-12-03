# Load tests

k6 tests that put load on the running API **and verify every response**: status, body, business rules and
concurrency invariants, not only latency. Each run writes a report folder with an HTML report, the k6
time-series dashboard, Markdown, JUnit XML, the raw summary and container CPU/memory samples.

```sh
docker compose up -d --build          # or any running API; set BASE_URL
loadtest/run.sh smoke                 # every route + error contract (run first)
loadtest/run.sh load                  # mixed traffic, 2 minutes
PROFILE=stress loadtest/run.sh load   # ramp to 6x: where does latency degrade?
loadtest/run.sh contention            # same-row races: one winner, idempotent repeats
loadtest/run.sh pagination            # keyset paging under concurrent writes
```

Prerequisite: [k6](https://grafana.com/docs/k6/latest/set-up/install-k6/) ≥ 1.0 (without it, `run.sh` uses the
`grafana/k6` image on the host network). Exit code is k6's: `0` all thresholds met, `99` a threshold failed.

## Tests

| Test | What it proves | Load shape |
|---|---|---|
| `smoke` | Every route answers as documented: happy paths, every RFC 9457 problem (400/404/405/409/415/503), `X-Trace-Id`, cache eviction, settle idempotency, void/pay conflicts, invoice periods (month-end clamping). **All checks must pass.** | 1 VU, `SMOKE_ITERATIONS` (3) |
| `load` | Six flows side by side, each response verified: `browse` (plans, 0.5% create + duplicate), `read` (cached subscription), `signup` (create + read your write), `lifecycle` (create → pause → resume → renew → invoices → pay → cancel → read), `billing` (renew → settle twice / void twice → conflicting action), `search` (up to 3 pages, filter and order across pages) | arrival rates per flow, see `PROFILE` |
| `contention` | `PARALLEL` (10) identical or conflicting requests on one row at once: exactly one pause / cancel / payment / settlement with distinct payments / plan per code; settle with the same payment always succeeds with one `paidAt`; concurrent renewals produce contiguous, distinct periods; void vs pay has one consistent outcome | `CONTENTION_VUS` (4) for `CONTENTION_DURATION` (1m) |
| `pagination` | Over `SEED_COUNT` (300) rows on three tied dates, while writers insert into the same range and cancel: every walk sees each seeded row exactly once, in `(startDate, id)` descending order, full pages, filter honoured; first vs deep page latency | `WALKERS` (4) + `WRITE_RATE` (20/s) for `PAGINATION_DURATION` (1m) |

### `load` profiles

| `PROFILE` | Shape | Use |
|---|---|---|
| `load` (default) | constant rates for `DURATION` (2m) | baseline, regression check |
| `stress` | 1x → 2x → 4x → 6x → 6x → 1x, `STAGE` (1m) each | find the knee of the latency curve |
| `spike` | 1x for 1m, `SPIKE_FACTOR` (8x) for 30s, back to 1x for 1m | burst absorption and recovery |
| `soak` | constant rates for `SOAK_DURATION` (30m) | leaks, pool exhaustion, drift |

At 1x the flows start 60 (browse), 120 (read), 30 (signup), 8 (lifecycle), 8 (billing) and 20 (search) iterations
per second, about 470 requests/s. `RATE_FACTOR` scales all of them.

## Knobs

| Variable | Default | Meaning |
|---|---|---|
| `BASE_URL` | `http://localhost:8080` | API under test |
| `ACCESS_TOKEN` | — | Bearer token when `Auth__Authority` is set (writes need the `admin` role) |
| `S2S` | `false` | Smoke: Billing + outbox configured, so renewals answer 202/404 instead of 503 |
| `RATE_FACTOR` | `1` | Scale every arrival rate of `load` |
| `SLO_FACTOR` | `1` | Scale every latency budget (e.g. `2` on a slow machine) |
| `VU_HEADROOM` | `1` | `load`: VUs pre-allocated per flow = peak rate × flow p95 budget × this; raise it if the report shows dropped iterations |
| `MAX_ERROR_RATE` | `0.01` | Allowed share of unexpected statuses |
| `HTTP_TIMEOUT` | `30s` | Per request |
| `DASHBOARD` | `true` | Export the k6 web dashboard (live at http://localhost:5665 during the run) |
| `RESOURCE_CONTAINERS` | API + PostgreSQL of `compose.yaml` | Containers sampled with `docker stats` |
| `REPORT_DIR` | `loadtest/reports/<test>[-<profile>]-<UTC time>` | Output folder |

## Reading the report

`report.html` opens with the verdict (PASSED only when every threshold holds and the test actually ran),
run metadata (commit, target, profile) and headline numbers, then:

- **SLO thresholds**: every budget with the observed value. Latency budgets are p95 per endpoint, per flow
  (each request) and per flow end to end; plus error rate, check rate, and zero contract/invariant violations.
- **Scenarios**: requests, rate, failures, latency percentiles and end-to-end flow p95 per user flow.
- **Concurrency & consistency invariants**: per race or walk, how many assertions ran and how many broke.
- **Endpoints**: the same table per route template (`POST /subscriptions/{id}/pause`, ...).
- **Business operations**: subscriptions created, invoices issued/paid/settled/voided, pages read, ...
- **Container resources**: CPU and memory average/peak of the API and PostgreSQL during the run.
- **Checks**: every named assertion with pass/fail counts; failing ones first and highlighted.
- **HTTP timing breakdown**: blocked, connecting, sending, waiting (server time), receiving.

`dashboard.html` (k6 web dashboard export) has the time series: throughput, latency percentiles and VUs over
time, which is where a stress or spike run shows when latency started to climb. `junit.xml` feeds CI test
reporting; `report.md` fits a PR comment; `summary.json` holds k6's full summary for your own analysis.

Failures are logged by k6 as warnings with the response body (`MAX_LOGGED_FAILURES` per VU, default 5).

**Close the live dashboard (http://localhost:5665) before the test ends.** While a browser is still connected,
k6 does not exit after the run: the reports are not written and the next test does not start.

## Notes

- Tests create data and never delete it; point them at a disposable database (`docker compose down -v`).
- Latency budgets assume the API, database and k6 on one machine. Over a network or on a small laptop, raise
  `SLO_FACTOR` rather than editing the budgets.
- The renewal saga (`POST /subscriptions/{id}/renewals` → Billing → Payments → settle) needs the .NET Billing,
  Payments and Relay services; the smoke test only checks the route's configured/not-configured contract, and the
  `billing` flow exercises the settle/void endpoints those services call.
