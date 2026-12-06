#!/usr/bin/env bash
# Run one K6 scenario in the pinned stock K6 image and write its HTML dashboard to
# tests/Load/results/<htmlPrefix><scenario>.html and its end-of-test summary to
# tests/Load/results/<htmlPrefix><scenario>-summary.json. The GATEWAY_* and IAM_* variables of the gateway scenarios
# are passed through to K6 when they are set (see docs/load-testing.md). For `gateway-federation` with the smoke
# profile, the run also fails when the p99 of the stub-only query through the router exceeds its p99 through the
# router bypass by more than the router-hop budget (`routerHop.smoke.threshold`); that check needs jq.
set -euo pipefail

usage="Usage: execute-load-test.sh <scenario> [runSmoke] [runAverage] [runStress] [runSpike] [htmlPrefix]"

LOAD_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${LOAD_DIR}/../.." && pwd)"

scenario="${1:-}"
run_smoke="${2:-true}"
run_average="${3:-true}"
run_stress="${4:-true}"
run_spike="${5:-true}"
html_prefix="${6:-}"

if [[ -z "${scenario}" ]] || ! "${LOAD_DIR}/get-load-test-scenarios.sh" | grep -qxF -- "${scenario}"; then
  echo "${usage}" >&2
  exit 2
fi

# The environment variables a scenario cannot run without. A scenario that names variables is skipped, with a
# notice and status 0, when one of them is unset: the isolated environment alone has neither a gateway nor an
# administrator token, and the gateway jobs of the workflows set them (docs/load-testing.md).
case "${scenario}" in
  gateway-proxy | gateway-federation) required="GATEWAY_URL GATEWAY_ACCESS_TOKEN" ;;
  iam-management) required="IAM_ADMIN_TOKEN IAM_NO_RIGHTS_TOKEN" ;;
  *) required="" ;;
esac
missing=""
for variable in ${required}; do
  [[ -n "${!variable:-}" ]] || missing="${missing} ${variable}"
done
if [[ -n "${missing}" ]]; then
  echo "Skipping scenario ${scenario}: not set:${missing}"
  exit 0
fi

# The K6 image is pinned in make/tool-versions.mk (lines of the form `export NAME := value`).
if [[ -z "${K6_IMAGE:-}" ]]; then
  K6_IMAGE="$(sed -n 's/^export K6_IMAGE[[:space:]]*:=[[:space:]]*//p' "${REPO_ROOT}/make/tool-versions.mk" | head -n 1)"
fi
if [[ -z "${K6_IMAGE}" ]]; then
  echo "Error: K6_IMAGE is not set and not found in make/tool-versions.mk." >&2
  exit 1
fi

# The management scenario writes as an IAM administrator, which only the first bootstrapped principal of an empty
# database is. With IAM_BOOTSTRAP_ADMIN set (the principal named by the subject of IAM_ADMIN_TOKEN) and the
# isolated environment of scripts/with-load-test-stack.sh running (it exports LOAD_TEST_PROJECT), the principal
# is bootstrapped in the production container before the run.
if [[ "${scenario}" == "iam-management" && -n "${IAM_BOOTSTRAP_ADMIN:-}" && -n "${LOAD_TEST_PROJECT:-}" ]]; then
  docker compose -p "${LOAD_TEST_PROJECT}" -f "${REPO_ROOT}/docker-compose.yml" \
    -f "${REPO_ROOT}/docker-compose.load_test.override.yml" \
    exec -T app /app/service iam-bootstrap --admin-service "${IAM_BOOTSTRAP_ADMIN}"
fi

echo "Executing load test for scenario: ${scenario}"
echo "Options - Smoke: ${run_smoke}, Average: ${run_average}, Stress: ${run_stress}, Spike: ${run_spike}"

mkdir -p "${LOAD_DIR}/results"
summary="results/${html_prefix}${scenario}-summary.json"
rm -f "${LOAD_DIR}/${summary}"

# The router-hop check of `gateway-federation` (Story 9.4 of issue #27, NFR-17): the p99 of the stub-only query sent
# to the gateway without the router bypass (variant `stub-router`) minus its p99 through the bypass (variant
# `stub-bypass`), at the smoke rate, against `routerHop.smoke.threshold` of config.json, or of config.json.dist when
# config.json does not name the scenario (as tests/Load/utils/gatewayLoad.js reads it). Skipped with a notice when
# the run had no `stub-router` variant (GATEWAY_NOBYPASS_URL unset). Returns 1 above the budget.
check_router_hop() {
  local config="${LOAD_DIR}/config.json" budget bypass router
  command -v jq >/dev/null || { echo "Error: jq is required for the router-hop check of ${scenario}." >&2; return 1; }
  if ! jq -e '.endpoints["gateway-federation"]' "${config}" >/dev/null 2>&1; then
    config="${LOAD_DIR}/config.json.dist"
  fi
  budget="$(jq -r '.endpoints["gateway-federation"].routerHop.smoke.threshold // empty' "${config}")"
  bypass="$(jq -r '.metrics["http_req_duration{test_type:smoke,variant:stub-bypass}"]["p(99)"] // empty' "${LOAD_DIR}/${summary}")"
  router="$(jq -r '.metrics["http_req_duration{test_type:smoke,variant:stub-router}"]["p(99)"] // empty' "${LOAD_DIR}/${summary}")"
  if [[ -z "${router}" ]]; then
    echo "Router hop: not measured (no variant stub-router; GATEWAY_NOBYPASS_URL is not set)"
    return 0
  fi
  if [[ -z "${budget}" || -z "${bypass}" ]]; then
    echo "Error: the router-hop check of ${scenario} found no budget or no stub-bypass p99." >&2
    return 1
  fi
  echo "Router hop at the smoke rate: p99 ${router} ms through the router, ${bypass} ms through the bypass (budget ${budget} ms)"
  jq -n -e --argjson router "${router}" --argjson bypass "${bypass}" --argjson budget "${budget}" \
    '$router - $bypass <= $budget' >/dev/null || {
    echo "Error: the router hop adds more than ${budget} ms at p99." >&2
    return 1
  }
}

status=0
docker run --rm --network host --user "$(id -u):$(id -g)" \
  -v "${LOAD_DIR}:/loadTests" -e API_HOST -e API_PORT \
  -e GATEWAY_URL -e GATEWAY_WS_URL -e GATEWAY_ACCESS_TOKEN -e GATEWAY_REVOKED_TOKEN -e GATEWAY_EXPECT_1001 \
  -e GATEWAY_REST_PATH -e GATEWAY_GRAPHQL_PATH -e GATEWAY_ANONYMOUS_PATH -e GATEWAY_RATE_LIMITED_PATH \
  -e GATEWAY_WS_PATH -e GATEWAY_SSE_PATH -e GATEWAY_FEDERATION_HOST -e GATEWAY_FEDERATION_PATH \
  -e GATEWAY_DOCS_HOST -e GATEWAY_DOCS_PATH -e GATEWAY_NOBYPASS_URL -e IAM_ADMIN_TOKEN -e IAM_NO_RIGHTS_TOKEN \
  -e K6_WEB_DASHBOARD=true -e K6_WEB_DASHBOARD_PORT=-1 -e K6_WEB_DASHBOARD_PERIOD=1s \
  -e K6_WEB_DASHBOARD_EXPORT="/loadTests/results/${html_prefix}${scenario}.html" \
  "${K6_IMAGE}" run --summary-trend-stats='avg,min,med,max,p(95),p(99)' \
  --summary-export="/loadTests/${summary}" "/loadTests/scripts/${scenario}.js" \
  -e run_smoke="${run_smoke}" -e run_average="${run_average}" -e run_stress="${run_stress}" -e run_spike="${run_spike}" \
  || status=$?

if [[ "${scenario}" == "gateway-federation" && "${run_smoke}" != "false" && -f "${LOAD_DIR}/${summary}" ]]; then
  check_router_hop || { [[ "${status}" -ne 0 ]] || status=1; }
fi
exit "${status}"
