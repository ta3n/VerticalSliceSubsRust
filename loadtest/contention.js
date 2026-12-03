// Races on the same row: N identical (or conflicting) requests are fired at once with http.batch, and the outcome
// must be what the row locks promise: exactly one winner, idempotent repeats, gap-free renewals.
//   CONTENTION_VUS=4 CONTENTION_DURATION=1m PARALLEL=10 loadtest/run.sh contention
import http from 'k6/http';
import { BASE, batch, call, invariant, json, newPlanCode, newSubscription, op, request, timeFlow, uuid, addMonths } from './lib/api.js';
import { thresholds, TREND_STATS } from './lib/slo.js';
import { makeHandleSummary } from './lib/report.js';

const N = Number(__ENV.PARALLEL || 10);

const RACES = ['pause', 'cancel', 'renew', 'pay', 'settle-same-payment', 'settle-distinct-payments', 'void-vs-pay', 'plan-code'];

export const options = {
  scenarios: {
    races: {
      executor: 'constant-vus',
      vus: Number(__ENV.CONTENTION_VUS || 4),
      duration: __ENV.CONTENTION_DURATION || '1m',
    },
  },
  thresholds: thresholds({
    endpoints: {
      'POST /subscriptions': 300,
      'POST /subscriptions/{id}/pause': 500,
      'DELETE /subscriptions/{id}': 500,
      'POST /subscriptions/{id}/renew': 500,
      'GET /subscriptions/{id}': 300,
      'GET /subscriptions/{id}/invoices': 300,
      'POST /invoices/{id}/pay': 500,
      'POST /invoices/{id}/settle': 500,
      'POST /invoices/{id}/void': 500,
      'GET /invoices/{id}': 300,
      'POST /plans': 500,
    },
    scenarios: { races: { p95: 500, flowP95: 5000 } },
    races: RACES,
    ops: ['races_run'],
  }),
  summaryTrendStats: TREND_STATS,
  // http.batch sends at most 6 requests per host at once by default: let all N race.
  batch: N,
  batchPerHost: N,
};

export const handleSummary = makeHandleSummary('contention', `${RACES.length} races, ${N} concurrent requests each, on the same row: exactly one winner, idempotent repeats, gap-free renewals.`);

export function setup() {
  const res = http.get(`${BASE}/health/ready`);
  if (res.status !== 200) throw new Error(`API not ready at ${BASE}: ${res.status}`);
}

const count = (responses, status) => responses.filter((r) => r.status === status).length;

function subscription() {
  const res = call('POST /subscriptions', '/subscriptions', { body: newSubscription(), expect: [201] });
  return json(res) || {};
}

function invoiceFor(subscriptionId) {
  return json(call('POST /subscriptions/{id}/renew', `/subscriptions/${subscriptionId}/renew`), 'invoice') || {};
}

function same(endpoint, path, options, n = N) {
  return Array.from({ length: n }, () => request(endpoint, path, options));
}

export default function () {
  timeFlow('races', () => {
    pauseRace();
    cancelRace();
    renewRace();
    payRace();
    settleSameRace();
    settleDistinctRace();
    voidVersusPayRace();
    planCodeRace();
    op('races_run');
  });
}

function pauseRace() {
  const s = subscription();
  if (!s.id) return;
  const responses = batch(same('POST /subscriptions/{id}/pause', `/subscriptions/${s.id}/pause`, { expect: [200, 409] }));
  invariant('pause', 'exactly one pause wins', count(responses, 200) === 1, `${count(responses, 200)} winners`);
  invariant('pause', 'every loser sees an invalid transition', count(responses, 409) === N - 1);
  const after = call('GET /subscriptions/{id}', `/subscriptions/${s.id}`);
  invariant('pause', 'the subscription ends paused', json(after, 'status') === 3);
}

function cancelRace() {
  const s = subscription();
  if (!s.id) return;
  const responses = batch(same('DELETE /subscriptions/{id}', `/subscriptions/${s.id}`, { expect: [204, 400] }));
  invariant('cancel', 'exactly one cancellation wins', count(responses, 204) === 1, `${count(responses, 204)} winners`);
  invariant('cancel', 'every loser sees already-canceled', count(responses, 400) === N - 1);
  const after = call('GET /subscriptions/{id}', `/subscriptions/${s.id}`);
  invariant('cancel', 'the subscription ends canceled (cache evicted)', json(after, 'status') === 2);
}

function renewRace() {
  const s = subscription();
  if (!s.id) return;
  const responses = batch(same('POST /subscriptions/{id}/renew', `/subscriptions/${s.id}/renew`));
  const invoices = responses.filter((r) => r.status === 200).map((r) => json(r, 'invoice'));
  invariant('renew', 'every concurrent renewal succeeds (serialised by the row lock)', invoices.length === N);
  // Periods chain from the end of the first period, one month each, no gap and no overlap.
  const starts = invoices.map((i) => i.periodStart).sort();
  let expected = addMonths(s.startDate, 1);
  let chained = true;
  for (const start of starts) {
    const invoice = invoices.find((i) => i.periodStart === start);
    if (start !== expected || invoice.periodEnd !== addMonths(start, 1)) chained = false;
    expected = invoice.periodEnd;
  }
  invariant('renew', 'renewed periods are contiguous and distinct', chained && new Set(starts).size === N, starts.join(','));
  const listed = call('GET /subscriptions/{id}/invoices', `/subscriptions/${s.id}/invoices`);
  invariant('renew', 'one invoice per renewal is stored', (json(listed, 'items') || []).length === N);
}

function payRace() {
  const s = subscription();
  const invoice = s.id && invoiceFor(s.id);
  if (!invoice || !invoice.id) return;
  const responses = batch(same('POST /invoices/{id}/pay', `/invoices/${invoice.id}/pay`, { expect: [200, 409] }));
  invariant('pay', 'exactly one payment wins', count(responses, 200) === 1, `${count(responses, 200)} winners`);
  invariant('pay', 'every loser sees not-payable', count(responses, 409) === N - 1);
}

function settleSameRace() {
  const s = subscription();
  const invoice = s.id && invoiceFor(s.id);
  if (!invoice || !invoice.id) return;
  const paymentId = uuid();
  const responses = batch(same('POST /invoices/{id}/settle', `/invoices/${invoice.id}/settle`, { body: { paymentId } }));
  invariant('settle-same-payment', 'a redelivered settle always succeeds', count(responses, 200) === N);
  const paidAt = new Set(responses.filter((r) => r.status === 200).map((r) => json(r, 'paidAt')));
  invariant('settle-same-payment', 'every response reports the same payment time', paidAt.size === 1, [...paidAt].join(','));
}

function settleDistinctRace() {
  const s = subscription();
  const invoice = s.id && invoiceFor(s.id);
  if (!invoice || !invoice.id) return;
  const requests = Array.from({ length: N }, () =>
    request('POST /invoices/{id}/settle', `/invoices/${invoice.id}/settle`, { body: { paymentId: uuid() }, expect: [200, 409] }),
  );
  const responses = batch(requests);
  invariant('settle-distinct-payments', 'exactly one payment settles the invoice', count(responses, 200) === 1, `${count(responses, 200)} winners`);
}

function voidVersusPayRace() {
  const s = subscription();
  const invoice = s.id && invoiceFor(s.id);
  if (!invoice || !invoice.id) return;
  const half = Math.max(1, Math.floor(N / 2));
  const requests = [
    ...same('POST /invoices/{id}/void', `/invoices/${invoice.id}/void`, { expect: [200, 409] }, half),
    ...same('POST /invoices/{id}/pay', `/invoices/${invoice.id}/pay`, { expect: [200, 409] }, half),
  ];
  const responses = batch(requests);
  const voids = responses.slice(0, half);
  const pays = responses.slice(half);
  const final = json(call('GET /invoices/{id}', `/invoices/${invoice.id}`), 'statusLabel');
  const payWon = count(pays, 200) === 1 && count(voids, 200) === 0 && final === 'PAID';
  const voidWon = count(pays, 200) === 0 && count(voids, 200) === half && final === 'VOID';
  invariant('void-vs-pay', 'either one payment wins and every void fails, or the void wins and every payment fails', payWon || voidWon,
    `pays ok ${count(pays, 200)}, voids ok ${count(voids, 200)}, final ${final}`);
}

function planCodeRace() {
  const body = { code: newPlanCode(), name: 'Race plan', amount: 1, currency: 'USD', interval: 'MONTH', trialDays: 0 };
  const responses = batch(same('POST /plans', '/plans', { body, expect: [201, 409] }));
  invariant('plan-code', 'exactly one plan is created for a code', count(responses, 201) === 1, `${count(responses, 201)} created`);
}
