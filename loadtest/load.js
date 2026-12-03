// Mixed production-like traffic: six user flows run side by side at fixed arrival rates, and every response is
// verified (status, body, business rules), not just timed.
//
//   PROFILE=load   (default) constant rates for DURATION (2m)
//   PROFILE=stress ramps every rate 1x → 2x → 4x → 6x (STAGE each, default 1m) to find where latency degrades
//   PROFILE=spike  1x, a sudden SPIKE_FACTOR (8x) burst for 30s, back to 1x: does it recover?
//   PROFILE=soak   constant rates for SOAK_DURATION (30m): leaks, pool exhaustion, slow drift
//
// RATE_FACTOR scales every rate (0.5 on a small laptop, 4 on a big box); SLO_FACTOR scales the latency budgets.
import http from 'k6/http';
import {
  BASE, addMonths, call, expectThat, isProblem, json, newPlanCode, newSubscription, op, pick, searchOrder, timeFlow, uuid,
} from './lib/api.js';
import { thresholds, TREND_STATS } from './lib/slo.js';
import { makeHandleSummary } from './lib/report.js';

const PROFILE = __ENV.PROFILE || 'load';
const RATE_FACTOR = Number(__ENV.RATE_FACTOR || 1);
const VU_HEADROOM = Number(__ENV.VU_HEADROOM || 1); // multiplies the pre-allocated VUs

// Iterations per second of each flow at 1x (one iteration = one pass through the flow).
const FLOWS = {
  browse: { rate: 60, exec: 'browse', p95: 100, flowP95: 300 },
  read: { rate: 120, exec: 'read', p95: 100, flowP95: 150 },
  signup: { rate: 30, exec: 'signup', p95: 200, flowP95: 400 },
  lifecycle: { rate: 8, exec: 'lifecycle', p95: 200, flowP95: 1500 },
  billing: { rate: 8, exec: 'billing', p95: 200, flowP95: 1200 },
  search: { rate: 20, exec: 'search', p95: 200, flowP95: 600 },
};

const ENDPOINTS = {
  'GET /plans': 100,
  'GET /plans/{code}': 100,
  'POST /plans': 200,
  'POST /subscriptions': 200,
  'GET /subscriptions/{id}': 100,
  'DELETE /subscriptions/{id}': 200,
  'POST /subscriptions/{id}/pause': 200,
  'POST /subscriptions/{id}/resume': 200,
  'POST /subscriptions/{id}/renew': 200,
  'POST /subscriptions/search': 200,
  'GET /subscriptions/{id}/invoices': 150,
  'POST /invoices/{id}/pay': 200,
  'POST /invoices/{id}/settle': 200,
  'POST /invoices/{id}/void': 200,
};

function scenario(name, flow) {
  const rate = Math.max(1, Math.round(flow.rate * RATE_FACTOR));
  // Concurrency needed = iterations per second × seconds per iteration. Pre-allocate enough VUs for the peak rate
  // with every flow taking its whole p95 budget, so a sudden jump (spike) never waits for VUs to be initialised
  // mid-run, which k6 reports as dropped iterations. maxVUs leaves room for slower-than-budget flows.
  const vus = (peak) => {
    const preAllocatedVUs = Math.max(2, Math.ceil(peak * (flow.flowP95 / 1000) * VU_HEADROOM));
    return { preAllocatedVUs, maxVUs: Math.max(preAllocatedVUs * 4, 10) };
  };
  const base = { exec: flow.exec, timeUnit: '1s' };
  switch (PROFILE) {
    case 'stress': {
      const stage = __ENV.STAGE || '1m';
      return Object.assign(base, vus(rate * 6), {
        executor: 'ramping-arrival-rate',
        startRate: rate,
        stages: [
          { target: rate, duration: '30s' },
          { target: rate * 2, duration: stage },
          { target: rate * 4, duration: stage },
          { target: rate * 6, duration: stage },
          { target: rate * 6, duration: stage },
          { target: rate, duration: '30s' },
        ],
      });
    }
    case 'spike': {
      const spike = rate * Number(__ENV.SPIKE_FACTOR || 8);
      return Object.assign(base, vus(spike), {
        executor: 'ramping-arrival-rate',
        startRate: rate,
        stages: [
          { target: rate, duration: '1m' },
          { target: spike, duration: '10s' },
          { target: spike, duration: '30s' },
          { target: rate, duration: '10s' },
          { target: rate, duration: '1m' },
        ],
      });
    }
    case 'soak':
      return Object.assign(base, vus(rate), { executor: 'constant-arrival-rate', rate, duration: __ENV.SOAK_DURATION || '30m' });
    case 'load':
      return Object.assign(base, vus(rate), { executor: 'constant-arrival-rate', rate, duration: __ENV.DURATION || '2m' });
    default:
      throw new Error(`Unknown PROFILE '${PROFILE}' (load|stress|spike|soak)`);
  }
}

export const options = {
  scenarios: Object.fromEntries(Object.entries(FLOWS).map(([name, flow]) => [name, scenario(name, flow)])),
  thresholds: thresholds({
    endpoints: ENDPOINTS,
    scenarios: Object.fromEntries(Object.entries(FLOWS).map(([name, f]) => [name, { p95: f.p95, flowP95: f.flowP95 }])),
    ops: ['subscription_created', 'subscription_paused', 'subscription_resumed', 'subscription_canceled', 'invoice_issued', 'invoice_paid', 'invoice_settled', 'invoice_voided', 'plan_created', 'search_pages'],
  }),
  summaryTrendStats: TREND_STATS,
};

export const handleSummary = makeHandleSummary(
  'load',
  `Mixed traffic (${Object.keys(FLOWS).join(', ')}) at fixed arrival rates; profile ${PROFILE}, rate factor ${RATE_FACTOR}. Every response is verified.`,
);

/** A pool of subscriptions for the read flow (served from the cache after the first read). */
export function setup() {
  const ready = http.get(`${BASE}/health/ready`);
  if (ready.status !== 200) throw new Error(`API not ready at ${BASE}: ${ready.status}`);
  const ids = [];
  for (let i = 0; i < Number(__ENV.READ_POOL || 100); i += 1) {
    const res = http.post(`${BASE}/subscriptions`, JSON.stringify(newSubscription()), { headers: { 'Content-Type': 'application/json', ...(__ENV.ACCESS_TOKEN ? { Authorization: `Bearer ${__ENV.ACCESS_TOKEN}` } : {}) } });
    if (res.status !== 201) throw new Error(`setup: create failed ${res.status} ${res.body}`);
    ids.push(res.json('id'));
  }
  const plans = http.get(`${BASE}/plans`, { headers: __ENV.ACCESS_TOKEN ? { Authorization: `Bearer ${__ENV.ACCESS_TOKEN}` } : {} });
  return { ids, planCodes: plans.json('items').map((p) => p.code) };
}

/**
 * Catalog browsing; one in 200 creates a plan and checks that the code cannot be taken twice. Plans cannot be
 * deleted and GET /plans returns all of them, so a higher share would grow the list until it dominates the run.
 */
export function browse(data) {
  timeFlow('browse', () => {
    const list = call('GET /plans', '/plans');
    expectThat('plan list is ordered by code', () => {
      const codes = json(list, 'items').map((p) => p.code);
      return codes.every((c, i) => i === 0 || codes[i - 1] <= c);
    }, list);
    const code = pick(data.planCodes);
    const plan = call('GET /plans/{code}', `/plans/${code}`);
    expectThat('plan read returns the code asked for', () => json(plan, 'code') === code, plan);
    if (Math.random() < 0.005) {
      const body = { code: newPlanCode(), name: 'Load plan', amount: 9.5, currency: 'EUR', interval: 'MONTH', trialDays: 0 };
      const created = call('POST /plans', '/plans', { body, expect: [201] });
      if (created.status === 201) op('plan_created');
      const dup = call('POST /plans', '/plans', { body, expect: [409] });
      expectThat('a plan code is taken only once', () => isProblem(dup, 409, 'plan-already-exists'), dup);
    }
  });
}

/** Hot reads of existing subscriptions (cache hits). */
export function read(data) {
  timeFlow('read', () => {
    const id = pick(data.ids);
    const res = call('GET /subscriptions/{id}', `/subscriptions/${id}`);
    expectThat('read returns the subscription asked for', () => json(res, 'id') === id, res);
  });
}

/** Create, then read your own write. */
export function signup() {
  timeFlow('signup', () => {
    const body = newSubscription();
    const created = call('POST /subscriptions', '/subscriptions', { body, expect: [201] });
    if (created.status !== 201) return;
    op('subscription_created');
    const id = json(created, 'id');
    const read = call('GET /subscriptions/{id}', `/subscriptions/${id}`);
    expectThat('a new subscription reads back unchanged', () => {
      const s = json(read);
      return s.serviceName === body.serviceName && s.price === body.price && s.startDate === body.startDate && s.status === 1;
    }, read);
  });
}

/** The whole life of a subscription: create → pause → resume → renew → invoices → pay → cancel → read. */
export function lifecycle() {
  timeFlow('lifecycle', () => {
    const body = newSubscription();
    const created = call('POST /subscriptions', '/subscriptions', { body, expect: [201] });
    if (created.status !== 201) return;
    op('subscription_created');
    const id = json(created, 'id');

    const paused = call('POST /subscriptions/{id}/pause', `/subscriptions/${id}/pause`);
    if (expectThat('pause → status 3', () => json(paused, 'status') === 3, paused)) op('subscription_paused');
    const resumed = call('POST /subscriptions/{id}/resume', `/subscriptions/${id}/resume`);
    if (expectThat('resume → status 1', () => json(resumed, 'status') === 1, resumed)) op('subscription_resumed');

    const renewed = call('POST /subscriptions/{id}/renew', `/subscriptions/${id}/renew`);
    const invoice = json(renewed, 'invoice');
    if (!invoice) return;
    op('invoice_issued');
    expectThat('renewal bills the price for the month after the first period', () => {
      const start = addMonths(body.startDate, 1);
      return Number(invoice.amount) === body.price && invoice.periodStart === start && invoice.periodEnd === addMonths(start, 1) && invoice.status === 1;
    }, renewed);

    const list = call('GET /subscriptions/{id}/invoices', `/subscriptions/${id}/invoices`);
    expectThat('the new invoice is listed', () => json(list, 'items').length === 1 && json(list, 'items.0.id') === invoice.id, list);
    const paid = call('POST /invoices/{id}/pay', `/invoices/${invoice.id}/pay`);
    if (expectThat('pay → PAID', () => json(paid, 'statusLabel') === 'PAID', paid)) op('invoice_paid');

    call('DELETE /subscriptions/{id}', `/subscriptions/${id}`, { expect: [204] });
    op('subscription_canceled');
    const after = call('GET /subscriptions/{id}', `/subscriptions/${id}`);
    expectThat('a canceled subscription reads as canceled', () => json(after, 'status') === 2, after);
  });
}

/** Invoice settlement and compensation: settle twice (idempotent) or void twice, then the conflicting action. */
export function billing() {
  timeFlow('billing', () => {
    const created = call('POST /subscriptions', '/subscriptions', { body: newSubscription(), expect: [201] });
    if (created.status !== 201) return;
    op('subscription_created');
    const id = json(created, 'id');
    const invoice = json(call('POST /subscriptions/{id}/renew', `/subscriptions/${id}/renew`), 'invoice');
    if (!invoice) return;
    op('invoice_issued');

    if (__ITER % 2 === 0) {
      const paymentId = uuid();
      const first = call('POST /invoices/{id}/settle', `/invoices/${invoice.id}/settle`, { body: { paymentId } });
      if (first.status === 200) op('invoice_settled');
      const again = call('POST /invoices/{id}/settle', `/invoices/${invoice.id}/settle`, { body: { paymentId } });
      expectThat('a redelivered settle is a no-op', () => json(again, 'paidAt') === json(first, 'paidAt') && json(again, 'status') === 2, again);
      const voided = call('POST /invoices/{id}/void', `/invoices/${invoice.id}/void`, { expect: [409] });
      expectThat('a settled invoice cannot be voided', () => isProblem(voided, 409, 'invoice-not-voidable'), voided);
    } else {
      const voided = call('POST /invoices/{id}/void', `/invoices/${invoice.id}/void`);
      if (voided.status === 200) op('invoice_voided');
      const again = call('POST /invoices/{id}/void', `/invoices/${invoice.id}/void`);
      expectThat('voiding twice is a no-op', () => json(again, 'status') === 3, again);
      const paid = call('POST /invoices/{id}/pay', `/invoices/${invoice.id}/pay`, { expect: [409] });
      expectThat('a void invoice cannot be paid', () => isProblem(paid, 409, 'invoice-not-payable'), paid);
    }
  });
}

/** Keyset paging: up to three pages, filtered or not; order and filter hold across pages. */
export function search() {
  timeFlow('search', () => {
    const status = pick([undefined, 'ACTIVE', 'PAUSED', 'CANCELED']);
    const code = { ACTIVE: 1, CANCELED: 2, PAUSED: 3 }[status];
    const seen = [];
    let cursor;
    for (let page = 0; page < 3; page += 1) {
      const res = call('POST /subscriptions/search', '/subscriptions/search', { body: { status, limit: 20, cursor } });
      const items = json(res, 'items') || [];
      op('search_pages');
      expectThat('search honours the status filter', () => code === undefined || items.every((x) => x.status === code), res);
      seen.push(...items);
      cursor = json(res, 'nextCursor');
      if (!cursor) break;
    }
    expectThat('search pages are in (startDate, id) descending order without repeats', () => {
      const ids = new Set(seen.map((x) => x.id));
      return ids.size === seen.length && seen.every((x, i) => i === 0 || searchOrder(seen[i - 1], x) < 0);
    });
  });
}
