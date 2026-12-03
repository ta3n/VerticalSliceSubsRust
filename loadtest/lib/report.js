// End-of-test reports from k6's summary data: a self-contained HTML page, Markdown (for PRs/CI), JUnit XML (one
// test case per SLO threshold, check and invariant), the raw summary JSON and a console digest. Files go to
// REPORT_DIR (run.sh creates it); the time-series charts are in the k6 web-dashboard export next to them.
import { INFO } from './slo.js';

const META_KEYS = ['TEST_NAME', 'PROFILE', 'BASE_URL', 'GIT_SHA', 'GIT_DIRTY', 'K6_VERSION', 'SLO_FACTOR', 'RATE_FACTOR'];

export function makeHandleSummary(testName, describe) {
  return function handleSummary(data) {
    const dir = (__ENV.REPORT_DIR || `loadtest/reports/${testName}-local`).replace(/\/+$/, '');
    const model = buildModel(data, testName, describe);
    return {
      stdout: consoleDigest(model, dir),
      [`${dir}/report.html`]: html(model),
      [`${dir}/report.md`]: markdown(model),
      [`${dir}/junit.xml`]: junit(model),
      [`${dir}/summary.json`]: JSON.stringify({ meta: model.meta, data }, null, 2),
    };
  };
}

// ---- model -------------------------------------------------------------------------------------------------

function parseKey(key) {
  const open = key.indexOf('{');
  if (open < 0 || !key.endsWith('}')) return { name: key, tags: null };
  const tags = {};
  for (const pair of key.slice(open + 1, -1).split(',')) {
    const i = pair.indexOf(':');
    tags[pair.slice(0, i).trim()] = pair.slice(i + 1).trim();
  }
  return { name: key.slice(0, open), tags };
}

function byTag(metrics, metricName, tagName) {
  const out = {};
  for (const [key, metric] of Object.entries(metrics)) {
    const { name, tags } = parseKey(key);
    if (name === metricName && tags && Object.keys(tags).length === 1 && tags[tagName] !== undefined) {
      out[tags[tagName]] = metric;
    }
  }
  return out;
}

function budgetOf(metric) {
  if (!metric || !metric.thresholds) return null;
  for (const [expr, state] of Object.entries(metric.thresholds)) {
    const m = /^p\(95\)<([\d.]+)$/.exec(expr);
    if (m) return { ms: Number(m[1]), ok: state.ok };
  }
  return null;
}

function flattenChecks(group, out = []) {
  for (const c of group.checks || []) out.push({ name: c.name, path: c.path, passes: c.passes, fails: c.fails });
  for (const g of group.groups || []) flattenChecks(g, out);
  return out;
}

function rowFor(label, metrics, tag) {
  const duration = byTag(metrics, 'http_req_duration', tag)[label];
  const reqs = byTag(metrics, 'http_reqs', tag)[label];
  const failed = byTag(metrics, 'http_req_failed', tag)[label];
  return {
    label,
    count: reqs ? reqs.values.count : 0,
    rate: reqs ? reqs.values.rate : 0,
    failures: failed ? failed.values.passes : 0,
    failRate: failed ? failed.values.rate : 0,
    stats: duration ? duration.values : {},
    budget: budgetOf(duration),
  };
}

function buildModel(data, testName, describe) {
  const m = data.metrics;
  const v = (name, field) => (m[name] && m[name].values ? m[name].values[field] : undefined);
  const durationMs = data.state.testRunDurationMs;
  const finished = new Date();
  const meta = {
    test: testName,
    description: describe || '',
    started: new Date(finished.getTime() - durationMs).toISOString(),
    finished: finished.toISOString(),
    durationMs,
  };
  for (const k of META_KEYS) if (__ENV[k]) meta[k] = __ENV[k];
  meta.dashboard = __ENV.DASHBOARD_FILE || '';

  const thresholds = [];
  for (const [key, metric] of Object.entries(m)) {
    for (const [expr, state] of Object.entries(metric.thresholds || {})) {
      if (!INFO.includes(expr)) thresholds.push({ metric: key, expr, ok: state.ok, values: metric.values });
    }
  }
  thresholds.sort((a, b) => Number(a.ok) - Number(b.ok) || a.metric.localeCompare(b.metric));

  const endpoints = Object.keys(byTag(m, 'http_reqs', 'endpoint'))
    .map((e) => rowFor(e, m, 'endpoint'))
    .sort((a, b) => a.label.localeCompare(b.label));
  const iterations = byTag(m, 'iterations', 'scenario');
  const checksByScenario = byTag(m, 'checks', 'scenario');
  const flows = byTag(m, 'flow_duration', 'flow');
  const scenarios = Object.keys(byTag(m, 'http_reqs', 'scenario'))
    .map((s) => {
      const row = rowFor(s, m, 'scenario');
      row.iterations = iterations[s] ? iterations[s].values.count : 0;
      row.checkRate = checksByScenario[s] ? checksByScenario[s].values.rate : undefined;
      row.flow = flows[s] && flows[s].values.max !== undefined && flows[s].values.max !== 0 ? flows[s].values : null;
      row.flowBudget = budgetOf(flows[s]);
      return row;
    })
    .sort((a, b) => a.label.localeCompare(b.label));

  const checks = flattenChecks(data.root_group).sort((a, b) => b.fails - a.fails || a.name.localeCompare(b.name));
  const ops = Object.entries(byTag(m, 'business_ops', 'op'))
    .map(([name, metric]) => ({ name, count: metric.values.count, rate: metric.values.rate }))
    .sort((a, b) => a.name.localeCompare(b.name));
  const raceChecks = byTag(m, 'checks', 'race');
  const races = Object.entries(byTag(m, 'invariant_violations', 'race'))
    .map(([name, metric]) => ({
      name,
      violations: metric.values.count,
      assertions: raceChecks[name] ? raceChecks[name].values.passes + raceChecks[name].values.fails : 0,
    }))
    .sort((a, b) => a.name.localeCompare(b.name));

  const timings = [
    ['blocked', 'http_req_blocked'],
    ['connecting', 'http_req_connecting'],
    ['TLS handshaking', 'http_req_tls_handshaking'],
    ['sending', 'http_req_sending'],
    ['waiting (server time)', 'http_req_waiting'],
    ['receiving', 'http_req_receiving'],
    ['total duration', 'http_req_duration'],
  ]
    .filter(([, k]) => m[k])
    .map(([label, k]) => ({ label, stats: m[k].values }));

  const overview = {
    requests: v('http_reqs', 'count') || 0,
    rps: v('http_reqs', 'rate') || 0,
    failRate: v('http_req_failed', 'rate') || 0,
    failures: v('http_req_failed', 'passes') || 0,
    checkRate: v('checks', 'rate'),
    checksPassed: v('checks', 'passes') || 0,
    checksFailed: v('checks', 'fails') || 0,
    iterations: v('iterations', 'count') || 0,
    dropped: v('dropped_iterations', 'count') || 0,
    vusMax: v('vus_max', 'max') || v('vus_max', 'value') || 0,
    contract: v('contract_violations', 'count') || 0,
    invariants: v('invariant_violations', 'count') || 0,
    p95: v('http_req_duration', 'p(95)'),
    p99: v('http_req_duration', 'p(99)'),
    received: v('data_received', 'count') || 0,
    sent: v('data_sent', 'count') || 0,
  };

  // Script-specific metrics (e.g. first vs deep page latency), anything that is not built in or shown above.
  const known = /^(http_|iteration|vus|data_|checks$|dropped_iterations$|group_duration$|contract_violations$|invariant_violations$|business_ops$|flow_duration$)/;
  const custom = Object.entries(m)
    .filter(([key]) => !key.includes('{') && !known.test(key))
    .map(([name, metric]) => ({ name, type: metric.type, contains: metric.contains, values: metric.values, budget: budgetOf(metric) }))
    .sort((a, b) => a.name.localeCompare(b.name));

  // No completed iteration means the test never ran (setup failed, target down): never a pass.
  if (!overview.iterations) thresholds.unshift({ metric: 'iterations', expr: 'count>0 (the test ran)', ok: false, values: { count: 0 } });
  const passed = thresholds.every((t) => t.ok);
  return { meta, passed, overview, thresholds, endpoints, scenarios, checks, ops, races, timings, custom, stats: data.options.summaryTrendStats };
}

// ---- formatting ----------------------------------------------------------------------------------------------

const fmtMs = (x) => (x === undefined || x === null || Number.isNaN(x) ? '–' : x >= 1000 ? `${(x / 1000).toFixed(2)} s` : `${x.toFixed(2)} ms`);
const fmtPct = (x) => (x === undefined || x === null ? '–' : `${(x * 100).toFixed(x > 0 && x < 0.001 ? 3 : 2)}%`);
const fmtNum = (x) => (x === undefined || x === null ? '–' : String(Math.round(x)).replace(/\B(?=(\d{3})+(?!\d))/g, ','));
const fmtRate = (x) => (x === undefined ? '–' : `${x.toFixed(1)}/s`);
function fmtBytes(n) {
  const units = ['B', 'KB', 'MB', 'GB'];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i += 1;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}
const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const STAT_COLS = ['avg', 'med', 'p(90)', 'p(95)', 'p(99)', 'max'];

// ---- HTML ----------------------------------------------------------------------------------------------------

function badge(ok, yes = 'PASS', no = 'FAIL') {
  return `<span class="badge ${ok ? 'ok' : 'bad'}">${ok ? yes : no}</span>`;
}

function latencyCells(row) {
  return STAT_COLS.map((s) => {
    const value = row.stats[s];
    const over = s === 'p(95)' && row.budget && !row.budget.ok;
    return `<td class="num${over ? ' over' : ''}">${fmtMs(value)}</td>`;
  }).join('');
}

function trafficTable(rows, first, extraHead = '', extraCells = () => '') {
  if (!rows.length) return '<p class="muted">No data.</p>';
  const head = `<tr><th>${first}</th><th>Requests</th><th>Rate</th><th>Failed</th>${STAT_COLS.map((s) => `<th>${s}</th>`).join('')}<th>p95 budget</th>${extraHead}</tr>`;
  const body = rows
    .map(
      (r) =>
        `<tr><td class="label">${esc(r.label)}</td><td class="num">${fmtNum(r.count)}</td><td class="num">${fmtRate(r.rate)}</td>` +
        `<td class="num${r.failures ? ' over' : ''}">${fmtNum(r.failures)} (${fmtPct(r.failRate)})</td>${latencyCells(r)}` +
        `<td class="num">${r.budget ? `${fmtMs(r.budget.ms)} ${badge(r.budget.ok, '✓', '✗')}` : '–'}</td>${extraCells(r)}</tr>`,
    )
    .join('');
  return `<table>${head}${body}</table>`;
}

function card(label, value, cls = '') {
  return `<div class="card ${cls}"><div class="value">${value}</div><div class="label">${label}</div></div>`;
}

function html(model) {
  const { meta, overview: o } = model;
  const metaRows = Object.entries({
    Test: meta.test,
    Profile: meta.PROFILE,
    Target: meta.BASE_URL,
    Started: meta.started,
    Finished: meta.finished,
    Duration: fmtMs(meta.durationMs),
    Commit: meta.GIT_SHA ? `${meta.GIT_SHA}${meta.GIT_DIRTY === 'true' ? ' (uncommitted changes)' : ''}` : undefined,
    k6: meta.K6_VERSION,
    'SLO factor': meta.SLO_FACTOR,
    'Rate factor': meta.RATE_FACTOR,
  })
    .filter(([, value]) => value !== undefined && value !== '')
    .map(([k, value]) => `<tr><th>${k}</th><td>${esc(value)}</td></tr>`)
    .join('');

  const failedChecks = model.checks.filter((c) => c.fails > 0);
  const thresholds = model.thresholds.length
    ? `<table><tr><th>Metric</th><th>Condition</th><th>Observed</th><th>Result</th></tr>${model.thresholds
        .map((t) => `<tr class="${t.ok ? '' : 'failrow'}"><td class="label">${esc(t.metric)}</td><td><code>${esc(t.expr)}</code></td><td class="num">${esc(observed(t))}</td><td>${badge(t.ok)}</td></tr>`)
        .join('')}</table>`
    : '<p class="muted">No thresholds.</p>';

  const scenarios = trafficTable(
    model.scenarios,
    'Scenario',
    '<th>Iterations</th><th>Checks</th><th>Flow p95</th>',
    (r) =>
      `<td class="num">${fmtNum(r.iterations)}</td><td class="num">${fmtPct(r.checkRate)}</td>` +
      `<td class="num${r.flowBudget && !r.flowBudget.ok ? ' over' : ''}">${r.flow ? fmtMs(r.flow['p(95)']) : '–'}${r.flowBudget ? ` / ${fmtMs(r.flowBudget.ms)}` : ''}</td>`,
  );

  const races = model.races.length
    ? `<table><tr><th>Invariant group</th><th>Assertions</th><th>Violations</th><th>Result</th></tr>${model.races
        .map((r) => `<tr class="${r.violations ? 'failrow' : ''}"><td class="label">${esc(r.name)}</td><td class="num">${fmtNum(r.assertions)}</td><td class="num">${fmtNum(r.violations)}</td><td>${badge(!r.violations, 'HOLDS', 'BROKEN')}</td></tr>`)
        .join('')}</table>`
    : '';

  const ops = model.ops.length
    ? `<table><tr><th>Operation</th><th>Count</th><th>Rate</th></tr>${model.ops
        .map((x) => `<tr><td class="label">${esc(x.name)}</td><td class="num">${fmtNum(x.count)}</td><td class="num">${fmtRate(x.rate)}</td></tr>`)
        .join('')}</table>`
    : '<p class="muted">No business operations recorded.</p>';

  const checks = `<table><tr><th>Check</th><th>Passed</th><th>Failed</th><th>Pass rate</th></tr>${model.checks
    .map((c) => {
      const total = c.passes + c.fails;
      return `<tr class="${c.fails ? 'failrow' : ''}"><td class="label">${esc(c.name)}</td><td class="num">${fmtNum(c.passes)}</td><td class="num">${fmtNum(c.fails)}</td><td class="num">${fmtPct(total ? c.passes / total : 1)}</td></tr>`;
    })
    .join('')}</table>`;

  const timings = `<table><tr><th>Phase</th>${STAT_COLS.map((s) => `<th>${s}</th>`).join('')}</tr>${model.timings
    .map((t) => `<tr><td class="label">${t.label}</td>${STAT_COLS.map((s) => `<td class="num">${fmtMs(t.stats[s])}</td>`).join('')}</tr>`)
    .join('')}</table>`;

  return `<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(meta.test)} — load test report</title>
<style>
:root{--bg:#fff;--fg:#1d2329;--muted:#66707a;--line:#e2e6ea;--card:#f6f8fa;--ok:#1a7f37;--bad:#cf222e;--okbg:#dafbe1;--badbg:#ffebe9}
@media (prefers-color-scheme:dark){:root{--bg:#0d1117;--fg:#e6edf3;--muted:#8b949e;--line:#30363d;--card:#161b22;--ok:#3fb950;--bad:#f85149;--okbg:#12261e;--badbg:#2d1214}}
*{box-sizing:border-box}body{margin:0;padding:32px;font:14px/1.5 system-ui,-apple-system,Segoe UI,sans-serif;background:var(--bg);color:var(--fg)}
h1{margin:0 0 4px;font-size:24px}h2{margin:32px 0 12px;font-size:18px;border-bottom:1px solid var(--line);padding-bottom:6px}
.muted{color:var(--muted)}.head{display:flex;justify-content:space-between;align-items:flex-start;gap:24px;flex-wrap:wrap}
.verdict{font-size:20px;font-weight:700;padding:8px 18px;border-radius:8px}.verdict.ok{background:var(--okbg);color:var(--ok)}.verdict.bad{background:var(--badbg);color:var(--bad)}
.cards{display:grid;grid-template-columns:repeat(auto-fill,minmax(150px,1fr));gap:12px;margin-top:20px}
.card{background:var(--card);border:1px solid var(--line);border-radius:8px;padding:12px}.card .value{font-size:20px;font-weight:650}.card .label{color:var(--muted);font-size:12px}
.card.bad .value{color:var(--bad)}.card.ok .value{color:var(--ok)}
table{border-collapse:collapse;width:100%;margin:8px 0;font-size:13px}th,td{border-bottom:1px solid var(--line);padding:6px 8px;text-align:left;vertical-align:top}
th{color:var(--muted);font-weight:600;white-space:nowrap}td.num{text-align:right;font-variant-numeric:tabular-nums;white-space:nowrap}td.label{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px}
td.over{color:var(--bad);font-weight:600}tr.failrow td{background:var(--badbg)}
.badge{display:inline-block;padding:0 8px;border-radius:10px;font-size:11px;font-weight:700}.badge.ok{background:var(--okbg);color:var(--ok)}.badge.bad{background:var(--badbg);color:var(--bad)}
table.meta{width:auto}table.meta th{text-align:left;padding-right:24px}code{font-family:ui-monospace,Menlo,monospace;font-size:12px}
details summary{cursor:pointer;color:var(--muted);margin:8px 0}a{color:inherit}
</style></head><body>
<div class="head"><div><h1>${esc(meta.test)} — load test report</h1><div class="muted">${esc(meta.description)}</div></div>
<div class="verdict ${model.passed ? 'ok' : 'bad'}">${model.passed ? 'PASSED' : 'FAILED'}</div></div>
<table class="meta">${metaRows}</table>
${meta.dashboard ? `<p>Time-series charts (throughput, latency, VUs over time): <a href="${esc(meta.dashboard)}">${esc(meta.dashboard)}</a></p>` : ''}
<div class="cards">
${card('requests', fmtNum(o.requests))}${card('throughput', fmtRate(o.rps))}${card('failed requests', `${fmtNum(o.failures)} (${fmtPct(o.failRate)})`, o.failures ? 'bad' : 'ok')}
${card('p95 latency', fmtMs(o.p95))}${card('p99 latency', fmtMs(o.p99))}${card('checks passed', fmtPct(o.checkRate), o.checksFailed ? 'bad' : 'ok')}
${card('contract violations', fmtNum(o.contract), o.contract ? 'bad' : 'ok')}${card('invariant violations', fmtNum(o.invariants), o.invariants ? 'bad' : 'ok')}
${card('iterations', fmtNum(o.iterations))}${card('dropped iterations', fmtNum(o.dropped), o.dropped ? 'bad' : '')}${card('max VUs', fmtNum(o.vusMax))}
${card('data in / out', `${fmtBytes(o.received)} / ${fmtBytes(o.sent)}`)}
</div>
<h2>SLO thresholds</h2>${thresholds}
<h2>Scenarios (flows)</h2><p class="muted">Each scenario runs one user flow; flow p95 is the end-to-end time of the whole flow.</p>${scenarios}
${races ? `<h2>Concurrency &amp; consistency invariants</h2>${races}` : ''}
<h2>Endpoints</h2>${trafficTable(model.endpoints, 'Endpoint')}
<h2>Business operations</h2>${ops}
${customHtml(model.custom)}
<!-- RESOURCES -->
<h2>Checks${failedChecks.length ? ` — ${failedChecks.length} failing` : ''}</h2>${checks}
<h2>HTTP timing breakdown</h2>${timings}
<p class="muted">Generated by loadtest/lib/report.js. Raw data: summary.json · CI: junit.xml · Markdown: report.md</p>
</body></html>
`;
}

function customValue(c) {
  if (c.type === 'trend') return STAT_COLS.map((s) => `${s} ${c.contains === 'time' ? fmtMs(c.values[s]) : (c.values[s] || 0).toFixed(2)}`).join(' · ');
  if (c.type === 'counter') return `${fmtNum(c.values.count)} (${fmtRate(c.values.rate)})`;
  if (c.type === 'rate') return fmtPct(c.values.rate);
  return `${c.values.value} (min ${c.values.min}, max ${c.values.max})`;
}

function customHtml(custom) {
  if (!custom.length) return '';
  return `<h2>Scenario metrics</h2><table><tr><th>Metric</th><th>Type</th><th>Values</th><th>Budget</th></tr>${custom
    .map((c) => `<tr><td class="label">${esc(c.name)}</td><td>${c.type}</td><td class="num">${customValue(c)}</td><td>${c.budget ? `p95 ${fmtMs(c.budget.ms)} ${badge(c.budget.ok, '✓', '✗')}` : '–'}</td></tr>`)
    .join('')}</table>`;
}

function observed(t) {
  const v = t.values || {};
  const m = /^(p\(\d+(?:\.\d+)?\)|avg|med|min|max|count|rate|value)/.exec(t.expr);
  if (!m) return '';
  const key = m[1];
  const value = v[key];
  if (value === undefined) return '–';
  if (key === 'rate') return fmtPct(value);
  if (key === 'count' || key === 'value') return fmtNum(value);
  return fmtMs(value);
}

// ---- Markdown ------------------------------------------------------------------------------------------------

function mdTraffic(rows, first) {
  if (!rows.length) return '_No data._\n';
  let s = `| ${first} | Requests | Rate | Failed | avg | p95 | p99 | max | p95 budget |\n|---|---:|---:|---:|---:|---:|---:|---:|---|\n`;
  for (const r of rows) {
    s += `| \`${r.label}\` | ${fmtNum(r.count)} | ${fmtRate(r.rate)} | ${fmtNum(r.failures)} (${fmtPct(r.failRate)}) | ${fmtMs(r.stats.avg)} | ${fmtMs(r.stats['p(95)'])} | ${fmtMs(r.stats['p(99)'])} | ${fmtMs(r.stats.max)} | ${r.budget ? `${fmtMs(r.budget.ms)} ${r.budget.ok ? '✅' : '❌'}` : '–'} |\n`;
  }
  return s;
}

function markdown(model) {
  const { meta, overview: o } = model;
  let s = `# ${meta.test} — load test report: ${model.passed ? '✅ PASSED' : '❌ FAILED'}\n\n`;
  if (meta.description) s += `${meta.description}\n\n`;
  s += `| | |\n|---|---|\n`;
  for (const [k, value] of Object.entries({ Profile: meta.PROFILE, Target: meta.BASE_URL, Started: meta.started, Duration: fmtMs(meta.durationMs), Commit: meta.GIT_SHA, k6: meta.K6_VERSION })) {
    if (value) s += `| ${k} | ${value} |\n`;
  }
  s += `\n## Overview\n\n| Requests | Throughput | Failed | p95 | p99 | Checks | Contract violations | Invariant violations | Dropped iterations |\n|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n`;
  s += `| ${fmtNum(o.requests)} | ${fmtRate(o.rps)} | ${fmtNum(o.failures)} (${fmtPct(o.failRate)}) | ${fmtMs(o.p95)} | ${fmtMs(o.p99)} | ${fmtPct(o.checkRate)} | ${fmtNum(o.contract)} | ${fmtNum(o.invariants)} | ${fmtNum(o.dropped)} |\n`;
  s += `\n## SLO thresholds\n\n| Metric | Condition | Observed | Result |\n|---|---|---:|---|\n`;
  for (const t of model.thresholds) s += `| \`${t.metric}\` | \`${t.expr}\` | ${observed(t)} | ${t.ok ? '✅' : '❌'} |\n`;
  s += `\n## Scenarios\n\n${mdTraffic(model.scenarios, 'Scenario')}`;
  if (model.races.length) {
    s += `\n## Invariants\n\n| Group | Assertions | Violations |\n|---|---:|---:|\n`;
    for (const r of model.races) s += `| ${r.name} | ${fmtNum(r.assertions)} | ${r.violations ? `❌ ${r.violations}` : '✅ 0'} |\n`;
  }
  s += `\n## Endpoints\n\n${mdTraffic(model.endpoints, 'Endpoint')}`;
  if (model.ops.length) {
    s += `\n## Business operations\n\n| Operation | Count | Rate |\n|---|---:|---:|\n`;
    for (const x of model.ops) s += `| ${x.name} | ${fmtNum(x.count)} | ${fmtRate(x.rate)} |\n`;
  }
  if (model.custom.length) {
    s += `\n## Scenario metrics\n\n| Metric | Values |\n|---|---|\n`;
    for (const c of model.custom) s += `| ${c.name} | ${customValue(c)} |\n`;
  }
  s += '\n<!-- RESOURCES -->\n';
  const failing = model.checks.filter((c) => c.fails);
  s += `\n## Failing checks\n\n`;
  if (!failing.length) s += '_None._\n';
  for (const c of failing) s += `- \`${c.name}\`: ${c.fails} failed, ${c.passes} passed\n`;
  return s;
}

// ---- JUnit ---------------------------------------------------------------------------------------------------

function junit(model) {
  const cases = [];
  for (const t of model.thresholds) {
    cases.push({ suite: 'thresholds', name: `${t.metric} ${t.expr}`, failure: t.ok ? null : `observed ${observed(t)}` });
  }
  for (const c of model.checks) {
    cases.push({ suite: 'checks', name: c.name, failure: c.fails ? `${c.fails} of ${c.passes + c.fails} failed` : null });
  }
  for (const r of model.races) {
    cases.push({ suite: 'invariants', name: r.name, failure: r.violations ? `${r.violations} violations` : null });
  }
  const suites = {};
  for (const c of cases) (suites[c.suite] = suites[c.suite] || []).push(c);
  const xml = Object.entries(suites)
    .map(([suite, list]) => {
      const failures = list.filter((c) => c.failure).length;
      const body = list
        .map((c) => `    <testcase classname="${esc(model.meta.test)}.${suite}" name="${esc(c.name)}">${c.failure ? `<failure message="${esc(c.failure)}"/>` : ''}</testcase>`)
        .join('\n');
      return `  <testsuite name="${esc(model.meta.test)}.${suite}" tests="${list.length}" failures="${failures}">\n${body}\n  </testsuite>`;
    })
    .join('\n');
  return `<?xml version="1.0" encoding="UTF-8"?>\n<testsuites name="k6 ${esc(model.meta.test)}">\n${xml}\n</testsuites>\n`;
}

// ---- console -------------------------------------------------------------------------------------------------

function pad(s, n, right) {
  s = String(s);
  if (s.length > n) s = `${s.slice(0, n - 1)}…`;
  return right ? s.padStart(n) : s.padEnd(n);
}

function consoleDigest(model, dir) {
  const { overview: o } = model;
  const lines = [];
  lines.push('');
  lines.push(`  ${model.meta.test} (${model.meta.PROFILE || 'default'}): ${model.passed ? 'PASSED' : 'FAILED'} in ${fmtMs(model.meta.durationMs)}`);
  lines.push(`  ${fmtNum(o.requests)} requests at ${fmtRate(o.rps)}, failed ${fmtPct(o.failRate)}, p95 ${fmtMs(o.p95)}, p99 ${fmtMs(o.p99)}, checks ${fmtPct(o.checkRate)}`);
  lines.push(`  contract violations ${o.contract}, invariant violations ${o.invariants}, dropped iterations ${o.dropped}`);
  lines.push('');
  lines.push(`  ${pad('scenario', 22)} ${pad('requests', 9, true)} ${pad('failed', 8, true)} ${pad('p95', 11, true)} ${pad('p99', 11, true)} ${pad('flow p95', 11, true)}`);
  for (const r of model.scenarios) {
    lines.push(`  ${pad(r.label, 22)} ${pad(fmtNum(r.count), 9, true)} ${pad(fmtNum(r.failures), 8, true)} ${pad(fmtMs(r.stats['p(95)']), 11, true)} ${pad(fmtMs(r.stats['p(99)']), 11, true)} ${pad(r.flow ? fmtMs(r.flow['p(95)']) : '–', 11, true)}`);
  }
  const failed = model.thresholds.filter((t) => !t.ok);
  if (failed.length) {
    lines.push('');
    lines.push('  failed thresholds:');
    for (const t of failed) lines.push(`    ✗ ${t.metric} ${t.expr} (observed ${observed(t)})`);
  }
  const failing = model.checks.filter((c) => c.fails);
  if (failing.length) {
    lines.push('');
    lines.push('  failing checks:');
    for (const c of failing.slice(0, 15)) lines.push(`    ✗ ${c.name}: ${c.fails}/${c.passes + c.fails}`);
  }
  for (const r of model.races.filter((x) => x.violations)) lines.push(`    ✗ invariant ${r.name}: ${r.violations} violations`);
  lines.push('');
  lines.push(`  reports: ${dir}/report.html · report.md · junit.xml · summary.json`);
  lines.push('');
  return lines.join('\n');
}
