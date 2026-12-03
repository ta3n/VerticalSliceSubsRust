#!/usr/bin/env bash
# Runs one k6 test against a running API and writes a report folder:
#   loadtest/reports/<test>-<profile>-<UTC time>/
#     report.html     verdict, SLOs, flows, endpoints, invariants, checks, timings, container resources
#     dashboard.html  k6 web-dashboard export: throughput, latency and VUs over time
#     report.md       the same tables in Markdown (PR comment, CI summary)
#     junit.xml       one test case per SLO threshold, check and invariant (CI test reporting)
#     summary.json    raw k6 summary data + run metadata
#     resources.csv   CPU / memory samples of the API and PostgreSQL containers
#
# Usage: loadtest/run.sh <smoke|load|contention|pagination> [extra k6 run arguments]
#   BASE_URL=http://localhost:8080   target (default)
#   PROFILE=load|stress|spike|soak   load test only
#   ACCESS_TOKEN=...                 bearer token when Auth:Authority is set
#   RATE_FACTOR, SLO_FACTOR, DURATION, ...  see the header of each test script
#   RESOURCE_CONTAINERS="subscription-management-rs-api-1 subscription-management-rs-postgres-1"
#   DASHBOARD=false                  skip the time-series export (it serves a live dashboard on :5665 meanwhile)
# Exit code: k6's (0 = all thresholds met, 99 = a threshold failed).
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
name=${1:-}
[[ $# -gt 0 ]] && shift
script="$root/loadtest/$name.js"
if [[ -z $name || ! -f $script ]]; then
  echo "usage: loadtest/run.sh <smoke|load|contention|pagination> [k6 run args]" >&2
  exit 2
fi

export BASE_URL=${BASE_URL:-http://localhost:8080}
if ! curl -fsS -m 5 "$BASE_URL/health/ready" >/dev/null; then
  echo "API not ready at $BASE_URL (start it: docker compose up -d --build)" >&2
  exit 1
fi

profile=${PROFILE:-}
[[ $name == load ]] && profile=${profile:-load}
stamp=$(date -u +%Y%m%dT%H%M%SZ)
label=$name; [[ -n $profile && $profile != "$name" ]] && label=$name-$profile
dir=${REPORT_DIR:-$root/loadtest/reports/$label-$stamp}
mkdir -p "$dir"
dir=$(cd "$dir" && pwd)

export REPORT_DIR=$dir TEST_NAME=$name
[[ -n $profile ]] && export PROFILE=$profile
export GIT_SHA=$(git -C "$root" rev-parse --short HEAD 2>/dev/null || echo unknown)
export GIT_DIRTY=$([[ -n $(git -C "$root" status --porcelain -- src migrations Cargo.toml 2>/dev/null) ]] && echo true || echo false)
if [[ ${DASHBOARD:-true} == true ]]; then
  export K6_WEB_DASHBOARD=true K6_WEB_DASHBOARD_EXPORT="$dir/dashboard.html" DASHBOARD_FILE=dashboard.html
fi

# ---- container resource sampling -----------------------------------------------------------------------------
containers=${RESOURCE_CONTAINERS:-subscription-management-rs-api-1 subscription-management-rs-postgres-1}
sampler=
running=()
if command -v docker >/dev/null 2>&1; then
  for c in $containers; do
    [[ $(docker inspect -f '{{.State.Running}}' "$c" 2>/dev/null) == true ]] && running+=("$c")
  done
fi
if ((${#running[@]})); then
  echo "time,container,cpu_percent,mem_mib" >"$dir/resources.csv"
  (
    while true; do
      now=$(date -u +%H:%M:%S)
      docker stats --no-stream --format '{{.Name}} {{.CPUPerc}} {{.MemUsage}}' "${running[@]}" 2>/dev/null |
        awk -v t="$now" '{
          cpu=$2; sub(/%/,"",cpu); mem=$3; v=mem+0; u=mem; gsub(/[0-9.]/,"",u)
          f=(u=="GiB"||u=="GB")?1024:(u=="KiB"||u=="kB")?1/1024:(u=="B")?1/1048576:1
          printf "%s,%s,%s,%.1f\n", t, $1, cpu, v*f }' >>"$dir/resources.csv"
      sleep 1
    done
  ) &
  sampler=$!
fi
stop_sampler() {
  if [[ -n $sampler ]]; then
    kill "$sampler" 2>/dev/null || true
    wait "$sampler" 2>/dev/null || true # 143: terminated by the kill above
    sampler=
  fi
}
trap stop_sampler EXIT

# ---- k6 ------------------------------------------------------------------------------------------------------
cd "$root"
status=0
if command -v k6 >/dev/null 2>&1; then
  export K6_VERSION=$(k6 version 2>/dev/null | awk '{print $2; exit}')
  k6 run "$@" "loadtest/$name.js" || status=$?
else
  # No local k6: the official image on the host network (Linux, OrbStack; Docker Desktop needs host networking on).
  export K6_VERSION="grafana/k6:latest (container)"
  env_args=()
  for var in $(compgen -e); do
    case $var in
      BASE_URL|PROFILE|ACCESS_TOKEN|REPORT_DIR|TEST_NAME|GIT_SHA|GIT_DIRTY|K6_VERSION|DASHBOARD_FILE|K6_*|RATE_FACTOR|VU_HEADROOM|SLO_FACTOR|MAX_ERROR_RATE|HTTP_TIMEOUT|DURATION|STAGE|SPIKE_FACTOR|SOAK_DURATION|READ_POOL|SMOKE_ITERATIONS|S2S|PARALLEL|CONTENTION_*|SEED_COUNT|PAGE_SIZE|PAGINATION_DURATION|WALKERS|WRITE_RATE|MAX_LOGGED_FAILURES)
        env_args+=(-e "$var") ;; # name only: docker reads the value from its environment, so no secret in argv
    esac
  done
  docker run --rm -i --network host --user "$(id -u):$(id -g)" -v "$root:$root" -w "$root" "${env_args[@]}" \
    docker.io/grafana/k6:latest run "$@" "loadtest/$name.js" || status=$?
fi
stop_sampler

# ---- resources into the reports ------------------------------------------------------------------------------
if [[ -s $dir/resources.csv ]] && (($(wc -l <"$dir/resources.csv") > 1)); then
  table=$(awk -F, 'NR>1 && $3!="" {
      n[$2]++; cpu[$2]+=$3; mem[$2]+=$4
      if ($3>cmax[$2]) cmax[$2]=$3; if ($4>mmax[$2]) mmax[$2]=$4
    } END { for (c in n) printf "%s|%d|%.1f|%.1f|%.1f|%.1f\n", c, n[c], cpu[c]/n[c], cmax[c], mem[c]/n[c], mmax[c] }' "$dir/resources.csv" | sort)
  {
    echo "## Container resources"
    echo
    echo "Sampled every ~2 s with docker stats (CPU 100% = one core). Raw samples: resources.csv"
    echo
    echo "| Container | Samples | CPU avg | CPU peak | Memory avg | Memory peak |"
    echo "|---|---:|---:|---:|---:|---:|"
    while IFS='|' read -r c n ca cm ma mm; do echo "| $c | $n | $ca% | $cm% | $ma MiB | $mm MiB |"; done <<<"$table"
  } >"$dir/resources.md"
  {
    echo '<h2>Container resources</h2><p class="muted">Sampled every ~2 s with docker stats (CPU 100% = one core). Raw samples: <a href="resources.csv">resources.csv</a></p>'
    echo '<table><tr><th>Container</th><th>Samples</th><th>CPU avg</th><th>CPU peak</th><th>Memory avg</th><th>Memory peak</th></tr>'
    while IFS='|' read -r c n ca cm ma mm; do
      echo "<tr><td class=\"label\">$c</td><td class=\"num\">$n</td><td class=\"num\">$ca%</td><td class=\"num\">$cm%</td><td class=\"num\">$ma MiB</td><td class=\"num\">$mm MiB</td></tr>"
    done <<<"$table"
    echo '</table>'
  } >"$dir/resources.html"
  for pair in "report.md:resources.md" "report.html:resources.html"; do
    target=$dir/${pair%%:*} snippet=$dir/${pair##*:}
    [[ -f $target ]] || continue
    awk -v snippet="$snippet" '/<!-- RESOURCES -->/ { while ((getline line < snippet) > 0) print line; next } { print }' "$target" >"$target.tmp" && mv "$target.tmp" "$target"
  done
  rm -f "$dir/resources.md" "$dir/resources.html"
fi

echo "Report: $dir/report.html"
exit "$status"
