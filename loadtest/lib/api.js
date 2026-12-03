// Shared client for the k6 scenarios: every call is tagged with its route template (`endpoint`), declares the
// statuses it expects (so `http_req_failed` counts only real failures) and records a named check. Business
// assertions go through `expectThat` (contract) or `invariant` (concurrency/consistency), which feed counters
// that the thresholds hold at zero.
import http from 'k6/http';
import { check } from 'k6';
import { Counter, Trend } from 'k6/metrics';

export const BASE = (__ENV.BASE_URL || 'http://localhost:8080').replace(/\/+$/, '');
const TIMEOUT = __ENV.HTTP_TIMEOUT || '30s';
const TOKEN = __ENV.ACCESS_TOKEN || '';
const MAX_LOGGED_FAILURES = Number(__ENV.MAX_LOGGED_FAILURES || 5);

/** A response with the wrong status, shape or content. */
export const contractViolations = new Counter('contract_violations');
/** A broken rule under concurrency: two winners of a race, a duplicate page item, a gap between periods. */
export const invariantViolations = new Counter('invariant_violations');
/** Business operations that succeeded (subscription_created, invoice_paid, ...), tagged with `op`. */
export const businessOps = new Counter('business_ops');
/** End-to-end duration of a multi-request flow, tagged with `flow`. */
export const flowDuration = new Trend('flow_duration', true);

let logged = 0;
function logFailure(what, res) {
  if (logged >= MAX_LOGGED_FAILURES) return;
  logged += 1;
  const body = res && res.body ? String(res.body).slice(0, 300) : '';
  console.warn(`[VU ${__VU}] ${what}${res ? ` -> ${res.status} ${body}` : ''}`);
}

function headers(hasBody, extra) {
  const h = Object.assign({ Accept: 'application/json' }, extra);
  if (hasBody && !h['Content-Type']) h['Content-Type'] = 'application/json';
  if (TOKEN) h.Authorization = `Bearer ${TOKEN}`;
  return h;
}

/**
 * The request object for `http.request`/`http.batch`.
 * @param endpoint route template with the method, e.g. "POST /subscriptions/{id}/pause" (the metric tag)
 * @param path the concrete path, e.g. `/subscriptions/${id}/pause`
 */
export function request(endpoint, path, { body, expect = [200], headers: extra, tags } = {}) {
  const method = endpoint.split(' ')[0];
  const payload = body === undefined || body === null ? null : typeof body === 'string' ? body : JSON.stringify(body);
  return {
    method,
    url: `${BASE}${path}`,
    body: payload,
    params: {
      headers: headers(payload !== null, extra),
      tags: Object.assign({ endpoint, name: endpoint }, tags),
      timeout: TIMEOUT,
      responseCallback: http.expectedStatuses(...expect),
    },
    expect,
    endpoint,
  };
}

/** Checks the status of a response to a `request(...)`; a mismatch is a contract violation. */
export function verifyStatus(req, res) {
  const ok = check(res, { [`${req.endpoint} -> ${req.expect.join('|')}`]: (r) => req.expect.includes(r.status) }, {
    endpoint: req.endpoint,
  });
  if (!ok) {
    contractViolations.add(1, { endpoint: req.endpoint });
    logFailure(`${req.endpoint} expected ${req.expect.join('|')}`, res);
  }
  return ok;
}

/** One call: send, check the status, return the response. */
export function call(endpoint, path, options) {
  const req = request(endpoint, path, options);
  const res = http.request(req.method, req.url, req.body, req.params);
  verifyStatus(req, res);
  return res;
}

/** Sends the requests concurrently (http.batch) and checks each status. */
export function batch(requests) {
  const responses = http.batch(requests.map((r) => [r.method, r.url, r.body, r.params]));
  responses.forEach((res, i) => verifyStatus(requests[i], res));
  return responses;
}

/** A named business assertion on a response; false is a contract violation. */
export function expectThat(name, condition, res, tags) {
  let ok;
  try {
    ok = typeof condition === 'function' ? Boolean(condition()) : Boolean(condition);
  } catch (e) {
    ok = false;
  }
  check(null, { [name]: () => ok }, tags);
  if (!ok) {
    contractViolations.add(1, tags);
    logFailure(name, res);
  }
  return ok;
}

/** A named concurrency/consistency rule, tagged with the race or walk it belongs to. */
export function invariant(group, name, condition, details) {
  const ok = Boolean(condition);
  check(null, { [`${group}: ${name}`]: () => ok }, { race: group });
  if (!ok) {
    invariantViolations.add(1, { race: group });
    logFailure(`${group}: ${name}${details ? ` (${details})` : ''}`);
  }
  return ok;
}

export function json(res, selector) {
  try {
    return selector === undefined ? res.json() : res.json(selector);
  } catch (e) {
    return undefined;
  }
}

/** Field-by-field equality (k6 does not keep the key order of parsed JSON). */
export function sameFields(a, b, keys) {
  return Boolean(a && b) && keys.every((k) => a[k] === b[k]);
}

/** RFC 9457 problem with the given status and slug, carrying the members every problem shares. */
export function isProblem(res, status, slug) {
  const body = json(res);
  return (
    res.status === status &&
    String(res.headers['Content-Type'] || '').startsWith('application/problem+json') &&
    body !== undefined &&
    body.type === `https://api.demo/errors/${slug}` &&
    body.status === status &&
    typeof body.traceId === 'string' &&
    typeof body.instance === 'string' &&
    typeof body.timestamp === 'string'
  );
}

export function op(name, n = 1) {
  businessOps.add(n, { op: name });
}

export function timeFlow(flow, fn) {
  const t0 = Date.now();
  const result = fn();
  flowDuration.add(Date.now() - t0, { flow });
  return result;
}

// ---- test data -------------------------------------------------------------------------------------------

export function uuid() {
  return crypto.randomUUID();
}

export function pick(items) {
  return items[Math.floor(Math.random() * items.length)];
}

const DATES = Array.from({ length: 24 }, (_, i) => {
  const d = new Date(Date.UTC(2025, i, 1 + (i % 27)));
  return d.toISOString().slice(0, 10);
});

/** A valid create-subscription body; a price with two decimals and a start date from a small set (ties). */
export function newSubscription(overrides) {
  const cents = 999 + Math.floor(Math.random() * 99000);
  return Object.assign(
    {
      // __VU/__ITER do not exist in setup().
      serviceName: `lt-${typeof __VU === 'undefined' ? 0 : __VU}-${typeof __ITER === 'undefined' ? 's' : __ITER}-${uuid().slice(0, 8)}`,
      price: Number((cents / 100).toFixed(2)),
      startDate: pick(DATES),
    },
    overrides,
  );
}

export function newPlanCode() {
  return `lt-${uuid().replace(/-/g, '').slice(0, 20)}`;
}

/** Order of the search: start date descending, then id descending (UUIDs compare as their hex text). */
export function searchOrder(a, b) {
  if (a.startDate !== b.startDate) return a.startDate < b.startDate ? 1 : -1;
  if (a.id === b.id) return 0;
  return a.id < b.id ? 1 : -1;
}

export function addMonths(isoDate, months) {
  const [y, m, d] = isoDate.split('-').map(Number);
  const first = new Date(Date.UTC(y, m - 1 + months, 1));
  const last = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0)).getUTCDate();
  first.setUTCDate(Math.min(d, last));
  return first.toISOString().slice(0, 10);
}
