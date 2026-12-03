// Keyset pagination under concurrent writes. setup() seeds SEED_COUNT active subscriptions on three start dates
// of a year no other test uses (so they sort first and tie on dates); walkers page through them while writers
// insert into the same date range and cancel their own rows. Each walk must see every seeded row exactly once,
// in (startDate, id) descending order, honour the filter, and deep pages must cost about as much as the first.
//   SEED_COUNT=300 PAGE_SIZE=25 PAGINATION_DURATION=1m loadtest/run.sh pagination
import http from 'k6/http';
import { Trend } from 'k6/metrics';
import { BASE, call, invariant, json, newSubscription, op, pick, searchOrder, timeFlow } from './lib/api.js';
import { thresholds, TREND_STATS } from './lib/slo.js';
import { makeHandleSummary } from './lib/report.js';

const SEED_COUNT = Number(__ENV.SEED_COUNT || 300);
const PAGE_SIZE = Number(__ENV.PAGE_SIZE || 25);
const DURATION = __ENV.PAGINATION_DURATION || '1m';

const firstPage = new Trend('search_first_page_duration', true);
const deepPage = new Trend('search_deep_page_duration', true);

export const options = {
  setupTimeout: '5m',
  scenarios: {
    walkers: { executor: 'constant-vus', vus: Number(__ENV.WALKERS || 4), duration: DURATION, exec: 'walk' },
    writers: {
      executor: 'constant-arrival-rate', rate: Number(__ENV.WRITE_RATE || 20), timeUnit: '1s', duration: DURATION,
      preAllocatedVUs: 5, maxVUs: 50, exec: 'write',
    },
  },
  thresholds: Object.assign(
    thresholds({
      endpoints: { 'POST /subscriptions/search': 200, 'POST /subscriptions': 200, 'DELETE /subscriptions/{id}': 200 },
      scenarios: { walkers: { p95: 200, flowP95: 5000 }, writers: { p95: 200 } },
      races: ['walk-active', 'walk-unfiltered'],
      ops: ['walks', 'pages', 'rows_written', 'rows_canceled'],
    }),
    {
      search_first_page_duration: ['p(95)<200'],
      search_deep_page_duration: ['p(95)<200'],
    },
  ),
  summaryTrendStats: TREND_STATS,
};

export const handleSummary = makeHandleSummary('pagination', `Keyset paging over ${SEED_COUNT} seeded rows (page size ${PAGE_SIZE}) while writers insert and cancel in the same range.`);

const auth = () => (__ENV.ACCESS_TOKEN ? { Authorization: `Bearer ${__ENV.ACCESS_TOKEN}` } : {});

export function setup() {
  const ready = http.get(`${BASE}/health/ready`);
  if (ready.status !== 200) throw new Error(`API not ready at ${BASE}: ${ready.status}`);
  const year = 3000 + Math.floor(Math.random() * 5000);
  const dates = [`${year}-06-03`, `${year}-06-02`, `${year}-06-01`];
  const ids = [];
  const bodies = Array.from({ length: SEED_COUNT }, (_, i) => newSubscription({ startDate: dates[i % 3], serviceName: `seed-${year}-${i}` }));
  for (let i = 0; i < bodies.length; i += 50) {
    const responses = http.batch(bodies.slice(i, i + 50).map((b) => ['POST', `${BASE}/subscriptions`, JSON.stringify(b), { headers: { 'Content-Type': 'application/json', ...auth() } }]));
    for (const r of responses) {
      if (r.status !== 201) throw new Error(`seed failed: ${r.status} ${r.body}`);
      ids.push(r.json('id'));
    }
  }
  return { year, dates, ids };
}

/** One full walk over the seeded range, filtered by ACTIVE or not filtered at all. */
export function walk(data) {
  timeFlow('walkers', () => {
    const filtered = Math.random() < 0.5;
    const group = filtered ? 'walk-active' : 'walk-unfiltered';
    const lowest = data.dates[data.dates.length - 1];
    const seen = [];
    let cursor;
    let pageNo = 0;
    let pagesOk = true;
    for (;;) {
      const t0 = Date.now();
      const res = call('POST /subscriptions/search', '/subscriptions/search', {
        body: { status: filtered ? 'ACTIVE' : undefined, limit: PAGE_SIZE, cursor },
      });
      (pageNo === 0 ? firstPage : deepPage).add(Date.now() - t0);
      op('pages');
      const items = json(res, 'items');
      if (!items) return;
      cursor = json(res, 'nextCursor');
      if (items.length > PAGE_SIZE || (cursor && items.length !== PAGE_SIZE)) pagesOk = false;
      if (filtered && items.some((x) => x.status !== 1)) pagesOk = false;
      seen.push(...items);
      pageNo += 1;
      // Past the seeded range (or the end): the walk is complete.
      if (!cursor || items.length === 0 || items[items.length - 1].startDate < lowest) break;
    }
    op('walks');
    const ids = seen.map((x) => x.id);
    invariant(group, 'no row appears twice', new Set(ids).size === ids.length);
    invariant(group, 'rows are in (startDate, id) descending order', seen.every((x, i) => i === 0 || searchOrder(seen[i - 1], x) < 0));
    invariant(group, 'pages are full except the last, and filtered pages hold only matches', pagesOk);
    const found = new Set(ids);
    const missing = data.ids.filter((id) => !found.has(id));
    invariant(group, 'every seeded row is seen exactly once', missing.length === 0, `${missing.length} of ${data.ids.length} missing after ${pageNo} pages`);
  });
}

/** Inserts into the seeded date range (rows before and after the walkers' cursors) and cancels half of them. */
export function write(data) {
  const created = call('POST /subscriptions', '/subscriptions', {
    body: newSubscription({ startDate: pick(data.dates), serviceName: `churn-${data.year}-${__VU}-${__ITER}` }),
    expect: [201],
  });
  if (created.status !== 201) return;
  op('rows_written');
  if (Math.random() < 0.5) {
    call('DELETE /subscriptions/{id}', `/subscriptions/${json(created, 'id')}`, { expect: [204] });
    op('rows_canceled');
  }
}
