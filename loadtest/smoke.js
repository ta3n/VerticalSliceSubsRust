// Smoke: every route and the error contract, a few iterations by one user. Every check must pass; run it first
// (and after a deploy) before putting load on the service.
//   loadtest/run.sh smoke                  SMOKE_ITERATIONS=3
// With Billing and the outbox configured (S2S=true) renewals answer 202/404 instead of 503.
import http from 'k6/http';
import { BASE, call, expectThat, sameFields, isProblem, json, newPlanCode, newSubscription, op, timeFlow, uuid, addMonths } from './lib/api.js';
import { thresholds, TREND_STATS } from './lib/slo.js';
import { makeHandleSummary } from './lib/report.js';

const S2S = __ENV.S2S === 'true';

const ENDPOINTS = {
  'GET /health/live': 500,
  'GET /health/ready': 500,
  'GET /health': 500,
  'GET /plans': 500,
  'GET /plans/{code}': 500,
  'POST /plans': 500,
  'POST /subscriptions': 500,
  'GET /subscriptions/{id}': 500,
  'DELETE /subscriptions/{id}': 500,
  'POST /subscriptions/{id}/pause': 500,
  'POST /subscriptions/{id}/resume': 500,
  'POST /subscriptions/{id}/renew': 500,
  'POST /subscriptions/{id}/renewals': 2500,
  'POST /subscriptions/search': 500,
  'GET /subscriptions/{id}/invoices': 500,
  'GET /invoices/{id}': 500,
  'POST /invoices/{id}/pay': 500,
  'POST /invoices/{id}/settle': 500,
  'POST /invoices/{id}/void': 500,
  'GET /invoices/{id}/renewal': 2500,
  'GET /{unknown}': 500,
  'PUT /plans': 500,
};

export const options = {
  scenarios: {
    smoke: { executor: 'per-vu-iterations', vus: 1, iterations: Number(__ENV.SMOKE_ITERATIONS || 3), maxDuration: '5m' },
  },
  thresholds: thresholds({
    endpoints: ENDPOINTS,
    scenarios: { smoke: { flowP95: 10000 } },
    ops: ['subscription_created', 'invoice_issued', 'invoice_paid', 'invoice_settled', 'invoice_voided', 'plan_created'],
    strictChecks: true,
  }),
  summaryTrendStats: TREND_STATS,
};

export const handleSummary = makeHandleSummary('smoke', 'Every route and the RFC 9457 error contract, one user, every check must pass.');

export default function () {
  timeFlow('smoke', () => {
    platform();
    plans();
    const id = subscriptionLifecycle();
    invoices(id);
    search();
    cancellation(id);
  });
}

function platform() {
  for (const path of ['/health/live', '/health/ready', '/health']) {
    const res = call(`GET ${path}`, path);
    expectThat(`GET ${path} reports UP`, () => json(res, 'status') === 'UP', res);
  }
  const traceId = `smoke-${uuid()}`;
  const echoed = call('GET /plans', '/plans', { headers: { 'X-Trace-Id': traceId } });
  expectThat('X-Trace-Id is echoed', () => echoed.headers['X-Trace-Id'] === traceId, echoed);
  const generated = call('GET /plans', '/plans');
  expectThat('X-Trace-Id is generated when absent', () => (generated.headers['X-Trace-Id'] || '').length > 0, generated);

  const unknown = call('GET /{unknown}', `/no-such-route-${uuid()}`, { expect: [404] });
  expectThat('unknown route is a not-found problem', () => isProblem(unknown, 404, 'not-found'), unknown);
  const wrongMethod = call('PUT /plans', '/plans', { body: {}, expect: [405] });
  expectThat('wrong method is a method-not-allowed problem', () => isProblem(wrongMethod, 405, 'method-not-allowed'), wrongMethod);
}

function plans() {
  const list = call('GET /plans', '/plans');
  const codes = (json(list, 'items') || []).map((p) => p.code);
  expectThat('plans are ordered by code', () => codes.length > 0 && codes.every((c, i) => i === 0 || codes[i - 1] <= c), list);
  expectThat('seed plans are listed', () => ['free', 'pro-monthly', 'pro-yearly'].every((c) => codes.includes(c)), list);

  const pro = call('GET /plans/{code}', '/plans/pro-monthly');
  expectThat('plan has the catalog fields', () => {
    const p = json(pro);
    return p.code === 'pro-monthly' && p.interval === 'MONTH' && p.currency === 'USD' && p.active === true && p.trialDays === 14;
  }, pro);
  const missing = call('GET /plans/{code}', `/plans/${newPlanCode()}`, { expect: [404] });
  expectThat('unknown plan is plan-not-found', () => isProblem(missing, 404, 'plan-not-found'), missing);

  const code = newPlanCode();
  const plan = { code, name: 'Smoke plan', amount: 19.99, currency: 'USD', interval: 'YEAR', trialDays: 7 };
  const created = call('POST /plans', '/plans', { body: plan, expect: [201] });
  expectThat('created plan has a Location', () => created.headers.Location === `/plans/${code}`, created);
  expectThat('created plan amount has scale 4', () => String(created.body).includes('"amount":19.9900'), created);
  op('plan_created');
  const duplicate = call('POST /plans', '/plans', { body: plan, expect: [409] });
  expectThat('duplicate plan is plan-already-exists', () => isProblem(duplicate, 409, 'plan-already-exists'), duplicate);
  const invalid = call('POST /plans', '/plans', { body: { code: '', amount: -1, currency: 'US', interval: 'WEEK', trialDays: 400 }, expect: [400] });
  expectThat('invalid plan lists every field', () => {
    const errors = json(invalid, 'errors') || {};
    return isProblem(invalid, 400, 'validation') && ['code', 'name', 'amount', 'currency', 'interval', 'trialDays'].every((f) => errors[f]);
  }, invalid);
}

function subscriptionLifecycle() {
  const body = newSubscription({ startDate: '2026-01-31' });
  const created = call('POST /subscriptions', '/subscriptions', { body, expect: [201] });
  const s = json(created) || {};
  op('subscription_created');
  expectThat('created subscription echoes the request', () => s.serviceName === body.serviceName && s.price === body.price && s.startDate === body.startDate && s.status === 1 && s.trialEndsAt === null, created);
  expectThat('created subscription has a Location', () => created.headers.Location === `/subscriptions/${s.id}`, created);

  const read = call('GET /subscriptions/{id}', `/subscriptions/${s.id}`);
  expectThat('read returns what was created', () => sameFields(json(read), s, ['id', 'serviceName', 'price', 'startDate', 'trialEndsAt', 'status']), read);

  const malformed = call('GET /subscriptions/{id}', '/subscriptions/not-a-uuid', { expect: [400] });
  expectThat('malformed id is malformed-request', () => isProblem(malformed, 400, 'malformed-request'), malformed);
  const missing = call('GET /subscriptions/{id}', `/subscriptions/${uuid()}`, { expect: [404] });
  expectThat('unknown subscription is subscription-not-found', () => isProblem(missing, 404, 'subscription-not-found'), missing);
  const wrongType = call('POST /subscriptions', '/subscriptions', { body: JSON.stringify(body), headers: { 'Content-Type': 'text/plain' }, expect: [415] });
  expectThat('non-JSON body is unsupported-media-type', () => isProblem(wrongType, 415, 'unsupported-media-type'), wrongType);
  const broken = call('POST /subscriptions', '/subscriptions', { body: '{"serviceName":', expect: [400] });
  expectThat('broken JSON is malformed-request', () => isProblem(broken, 400, 'malformed-request'), broken);
  const invalid = call('POST /subscriptions', '/subscriptions', { body: { serviceName: ' ', price: 0, startDate: '2026-01-10', trialEndsAt: '2026-01-01' }, expect: [400] });
  expectThat('invalid subscription lists every field', () => {
    const errors = json(invalid, 'errors') || {};
    return isProblem(invalid, 400, 'validation') && errors.serviceName && errors.price && errors.trialEndsAt;
  }, invalid);

  const paused = call('POST /subscriptions/{id}/pause', `/subscriptions/${s.id}/pause`);
  expectThat('pause sets status 3', () => json(paused, 'status') === 3, paused);
  const pausedTwice = call('POST /subscriptions/{id}/pause', `/subscriptions/${s.id}/pause`, { expect: [409] });
  expectThat('pausing a paused subscription is an invalid transition', () => isProblem(pausedTwice, 409, 'invalid-subscription-transition') && json(pausedTwice, 'from') === 'PAUSED', pausedTwice);
  const renewPaused = call('POST /subscriptions/{id}/renew', `/subscriptions/${s.id}/renew`, { expect: [409] });
  expectThat('a paused subscription does not renew', () => isProblem(renewPaused, 409, 'invalid-subscription-transition'), renewPaused);
  const resumed = call('POST /subscriptions/{id}/resume', `/subscriptions/${s.id}/resume`);
  expectThat('resume sets status 1', () => json(resumed, 'status') === 1, resumed);
  const resumedTwice = call('POST /subscriptions/{id}/resume', `/subscriptions/${s.id}/resume`, { expect: [409] });
  expectThat('resuming an active subscription is an invalid transition', () => isProblem(resumedTwice, 409, 'invalid-subscription-transition'), resumedTwice);
  return s.id;
}

function invoices(id) {
  const subscription = json(call('GET /subscriptions/{id}', `/subscriptions/${id}`)) || {};
  const issued = [];
  let periodStart = addMonths(subscription.startDate, 1);
  for (let i = 0; i < 3; i += 1) {
    const renewed = call('POST /subscriptions/{id}/renew', `/subscriptions/${id}/renew`);
    const invoice = json(renewed, 'invoice') || {};
    op('invoice_issued');
    expectThat('renewal invoices the next period', () => invoice.periodStart === periodStart && invoice.periodEnd === addMonths(periodStart, 1), renewed);
    expectThat('renewal invoice is open, in USD, for the price', () => invoice.status === 1 && invoice.statusLabel === 'OPEN' && invoice.currency === 'USD' && Number(invoice.amount) === subscription.price && invoice.paidAt === null, renewed);
    periodStart = invoice.periodEnd;
    issued.push(invoice);
  }
  const list = call('GET /subscriptions/{id}/invoices', `/subscriptions/${id}/invoices`);
  const items = json(list, 'items') || [];
  expectThat('invoices are listed newest first', () => items.length === 3 && items.map((x) => x.id).join() === issued.map((x) => x.id).reverse().join(), list);
  const unknownList = call('GET /subscriptions/{id}/invoices', `/subscriptions/${uuid()}/invoices`, { expect: [404] });
  expectThat('invoices of an unknown subscription is subscription-not-found', () => isProblem(unknownList, 404, 'subscription-not-found'), unknownList);

  // Manual payment.
  const [first, second, third] = issued;
  const got = call('GET /invoices/{id}', `/invoices/${first.id}`);
  expectThat('invoice reads back', () => json(got, 'id') === first.id, got);
  const missing = call('GET /invoices/{id}', `/invoices/${uuid()}`, { expect: [404] });
  expectThat('unknown invoice is invoice-not-found', () => isProblem(missing, 404, 'invoice-not-found'), missing);
  const paid = call('POST /invoices/{id}/pay', `/invoices/${first.id}/pay`);
  expectThat('pay marks the invoice paid', () => json(paid, 'status') === 2 && typeof json(paid, 'paidAt') === 'string', paid);
  op('invoice_paid');
  const payTwice = call('POST /invoices/{id}/pay', `/invoices/${first.id}/pay`, { expect: [409] });
  expectThat('paying twice is invoice-not-payable', () => isProblem(payTwice, 409, 'invoice-not-payable'), payTwice);
  const voidPaid = call('POST /invoices/{id}/void', `/invoices/${first.id}/void`, { expect: [409] });
  expectThat('voiding a paid invoice is invoice-not-voidable', () => isProblem(voidPaid, 409, 'invoice-not-voidable'), voidPaid);

  // Settlement by a collected payment: a repeat with the same payment is a no-op.
  const noPayment = call('POST /invoices/{id}/settle', `/invoices/${second.id}/settle`, { body: {}, expect: [400] });
  expectThat('settle without paymentId is a validation problem', () => isProblem(noPayment, 400, 'validation'), noPayment);
  const paymentId = uuid();
  const settled = call('POST /invoices/{id}/settle', `/invoices/${second.id}/settle`, { body: { paymentId } });
  op('invoice_settled');
  const again = call('POST /invoices/{id}/settle', `/invoices/${second.id}/settle`, { body: { paymentId } });
  expectThat('a repeated settle changes nothing', () => json(again, 'paidAt') === json(settled, 'paidAt') && json(again, 'status') === 2, again);
  const other = call('POST /invoices/{id}/settle', `/invoices/${second.id}/settle`, { body: { paymentId: uuid() }, expect: [409] });
  expectThat('settling with another payment is invoice-not-payable', () => isProblem(other, 409, 'invoice-not-payable'), other);

  // Compensation: void is idempotent and blocks payment.
  const voided = call('POST /invoices/{id}/void', `/invoices/${third.id}/void`);
  expectThat('void marks the invoice void', () => json(voided, 'status') === 3 && json(voided, 'statusLabel') === 'VOID', voided);
  op('invoice_voided');
  const voidTwice = call('POST /invoices/{id}/void', `/invoices/${third.id}/void`);
  expectThat('voiding twice changes nothing', () => json(voidTwice, 'status') === 3, voidTwice);
  const payVoid = call('POST /invoices/{id}/pay', `/invoices/${third.id}/pay`, { expect: [409] });
  expectThat('paying a void invoice is invoice-not-payable', () => isProblem(payVoid, 409, 'invoice-not-payable'), payVoid);

  // Renewal saga (needs Billing + outbox): without them both routes are billing-not-configured.
  const renewal = call('POST /subscriptions/{id}/renewals', `/subscriptions/${id}/renewals`, { expect: S2S ? [202] : [503] });
  expectThat('renewal collection status matches the configuration', () => (S2S ? renewal.status === 202 : isProblem(renewal, 503, 'billing-not-configured')), renewal);
  const status = call('GET /invoices/{id}/renewal', `/invoices/${first.id}/renewal`, { expect: S2S ? [404] : [503] });
  expectThat('renewal status matches the configuration', () => (S2S ? isProblem(status, 404, 'renewal-not-found') : isProblem(status, 503, 'billing-not-configured')), status);
}

function search() {
  const all = call('POST /subscriptions/search', '/subscriptions/search', { body: {} });
  expectThat('empty search returns the default page', () => (json(all, 'items') || []).length <= 20, all);
  const noBody = call('POST /subscriptions/search', '/subscriptions/search');
  expectThat('search without a body is the first page', () => Array.isArray(json(noBody, 'items')), noBody);
  const page = call('POST /subscriptions/search', '/subscriptions/search', { body: { status: 'ACTIVE', limit: 2 } });
  const items = json(page, 'items') || [];
  expectThat('filtered page holds only active subscriptions', () => items.every((x) => x.status === 1) && items.length <= 2, page);
  const cursor = json(page, 'nextCursor');
  if (cursor) {
    const next = call('POST /subscriptions/search', '/subscriptions/search', { body: { status: 'ACTIVE', limit: 2, cursor } });
    expectThat('next page does not repeat the first', () => (json(next, 'items') || []).every((x) => !items.some((y) => y.id === x.id)), next);
  }
  const badCursor = call('POST /subscriptions/search', '/subscriptions/search', { body: { cursor: 'not-a-cursor' }, expect: [400] });
  expectThat('invalid cursor is invalid-cursor', () => isProblem(badCursor, 400, 'invalid-cursor'), badCursor);
  const badStatus = call('POST /subscriptions/search', '/subscriptions/search', { body: { status: 'active' }, expect: [400] });
  expectThat('unknown status filter is invalid-subscription-status', () => isProblem(badStatus, 400, 'invalid-subscription-status'), badStatus);
}

function cancellation(id) {
  call('DELETE /subscriptions/{id}', `/subscriptions/${id}`, { expect: [204] });
  const read = call('GET /subscriptions/{id}', `/subscriptions/${id}`);
  expectThat('canceled subscription reads status 2 (cache evicted)', () => json(read, 'status') === 2, read);
  const twice = call('DELETE /subscriptions/{id}', `/subscriptions/${id}`, { expect: [400] });
  expectThat('canceling twice is subscription-already-canceled', () => isProblem(twice, 400, 'subscription-already-canceled'), twice);
  const missing = call('DELETE /subscriptions/{id}', `/subscriptions/${uuid()}`, { expect: [404] });
  expectThat('canceling an unknown subscription is subscription-not-found', () => isProblem(missing, 404, 'subscription-not-found'), missing);
  const resume = call('POST /subscriptions/{id}/resume', `/subscriptions/${id}/resume`, { expect: [409] });
  expectThat('a canceled subscription cannot resume', () => isProblem(resume, 409, 'invalid-subscription-transition'), resume);
}

export function setup() {
  const res = http.get(`${BASE}/health/ready`);
  if (res.status !== 200) throw new Error(`API not ready at ${BASE}: ${res.status}`);
}
