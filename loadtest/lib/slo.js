// Thresholds from latency budgets. Besides the real SLOs, each endpoint, scenario, flow and counter gets an
// informational threshold (`count>=0`, `rate>=0`, `max>=0`): k6 only puts sub-metrics that have a threshold in
// the summary, and the report needs them for its per-endpoint and per-scenario tables. The report hides those.

const FACTOR = Number(__ENV.SLO_FACTOR || 1); // scale every latency budget, e.g. 2 on a slow laptop
const MAX_ERROR_RATE = Number(__ENV.MAX_ERROR_RATE || 0.01);

export const INFO = ['count>=0', 'rate>=0', 'max>=0'];

const ms = (budget) => Math.round(budget * FACTOR);

/**
 * @param endpoints { "GET /plans": p95 budget in ms, ... }
 * @param scenarios { name: { p95, flowP95 } } — p95 of each request in the scenario, p95 of the whole flow
 * @param ops business operation names counted with `op(...)`
 * @param races invariant groups (contention races, pagination walks)
 */
export function thresholds({ endpoints = {}, scenarios = {}, ops = [], races = [], strictChecks = false } = {}) {
  const t = {
    http_req_failed: [`rate<${MAX_ERROR_RATE}`],
    checks: [strictChecks ? 'rate==1' : 'rate>0.99'],
    contract_violations: ['count==0'],
    invariant_violations: ['count==0'],
    dropped_iterations: ['count>=0'],
    iterations: ['count>=0'],
    http_req_duration: ['max>=0'],
  };
  for (const [endpoint, p95] of Object.entries(endpoints)) {
    t[`http_req_duration{endpoint:${endpoint}}`] = [`p(95)<${ms(p95)}`];
    t[`http_req_failed{endpoint:${endpoint}}`] = [`rate<${MAX_ERROR_RATE}`];
    t[`http_reqs{endpoint:${endpoint}}`] = ['count>=0'];
  }
  for (const [name, budget] of Object.entries(scenarios)) {
    if (budget.p95) t[`http_req_duration{scenario:${name}}`] = [`p(95)<${ms(budget.p95)}`];
    else t[`http_req_duration{scenario:${name}}`] = ['max>=0'];
    t[`http_req_failed{scenario:${name}}`] = [`rate<${MAX_ERROR_RATE}`];
    t[`http_reqs{scenario:${name}}`] = ['count>=0'];
    t[`iterations{scenario:${name}}`] = ['count>=0'];
    t[`checks{scenario:${name}}`] = [strictChecks ? 'rate==1' : 'rate>0.99'];
    t[`flow_duration{flow:${name}}`] = budget.flowP95 ? [`p(95)<${ms(budget.flowP95)}`] : ['max>=0'];
  }
  for (const name of ops) t[`business_ops{op:${name}}`] = ['count>=0'];
  for (const race of races) {
    t[`invariant_violations{race:${race}}`] = ['count==0'];
    t[`checks{race:${race}}`] = ['rate>=0'];
  }
  return t;
}

export const TREND_STATS = ['avg', 'min', 'med', 'p(90)', 'p(95)', 'p(99)', 'max'];
