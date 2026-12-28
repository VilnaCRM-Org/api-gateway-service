#!/usr/bin/env bash
#
# Lint, unit-test and render deploy/chart, check each render against the admission rules of
# bootstrap-infrastructure and run the tests of the alert rules (docs/helm-chart.md). Nothing is
# written to the repository.
#
# Usage: test-chart.sh [lint|test|render|rules|all]   (default: all)
#
# The library chart comes from GHCR at the version in Chart.yaml and must have the digest in
# deploy/chart/vilna-service.digest. The run fails when it cannot be fetched; it never skips.
#
# Environment:
#   VILNA_SERVICE_CHART_DIR   use this unpacked library instead of GHCR (local work only; refused in CI)
#   CHART_ADMISSION_CHECKER   path of platform_chart_admission.py from bootstrap-infrastructure;
#                             required in CI, otherwise its absence is reported and the check is skipped
#   CHART_OUTPUT_DIR          keep the renders here
#   HELM, DOCKER, PYTHON      the programs to use (default: helm with the helm-unittest plugin, docker
#                             and python3 with PyYAML)
set -euo pipefail

helm="${HELM:-helm}"
docker="${DOCKER:-docker}"
python="${PYTHON:-python3}"
root_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
source_chart="${root_dir}/deploy/chart"
registry='oci://ghcr.io/vilnacrm-org/charts'
# The same pin as platform/versions.yaml of bootstrap-infrastructure, whose vmalert reads the rules.
vmalert_tool='docker.io/victoriametrics/vmalert-tool:v1.157.0@sha256:37b1f648479ce1e5cec1f808cd37e2e9f94db420adca4e55a31252e62d7d3a1b'
workdir="$(mktemp -d)"
trap 'rm -rf "${workdir}"' EXIT

fail() {
  echo "test-chart: $*" >&2
  exit 1
}

mode="${1:-all}"
case "${mode}" in
  lint | test | render | rules | all) ;;
  *) fail "unknown mode '${mode}'; use lint, test, render, rules or all" ;;
esac
[[ $# -le 1 ]] || fail 'at most one mode'

command -v "${helm}" >/dev/null || fail "helm is not installed (docs/helm-chart.md, \"Run the checks\")"

wants() {
  [[ "${mode}" == all || "${mode}" == "$1" ]]
}

version="$(awk '$1 == "-" && $2 == "name:" { found = ($3 == "vilna-service") }
  found && $1 == "version:" { print $2; exit }' "${source_chart}/Chart.yaml")"
[[ "${version}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Chart.yaml must pin an exact vilna-service version, got '${version}'"
[[ ! -e "${source_chart}/charts" ]] || fail 'deploy/chart/charts must not exist: the library is resolved in a temporary copy'

chart="${workdir}/chart"
cp -R "${source_chart}" "${chart}"

if [[ -n "${VILNA_SERVICE_CHART_DIR:-}" ]]; then
  [[ "${CI:-}" != true ]] || fail 'VILNA_SERVICE_CHART_DIR is for local work; CI must use the published library'
  local_version="$(awk '$1 == "version:" { print $2; exit }' "${VILNA_SERVICE_CHART_DIR}/Chart.yaml")"
  [[ "${local_version}" == "${version}" ]] || fail "the local library is ${local_version}, Chart.yaml pins ${version}"
  mkdir -p "${chart}/charts"
  cp -R "${VILNA_SERVICE_CHART_DIR}" "${chart}/charts/vilna-service"
  echo "NOT the published library: vilna-service ${version} from ${VILNA_SERVICE_CHART_DIR}"
else
  digest="$(cat "${source_chart}/vilna-service.digest")"
  [[ "${digest}" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "deploy/chart/vilna-service.digest holds no digest ('${digest}')"
  if ! "${helm}" pull "${registry}/vilna-service" --version "${version}" --destination "${workdir}" >"${workdir}/pull.log" 2>&1; then
    cat "${workdir}/pull.log" >&2
    fail "cannot pull vilna-service ${version} from ${registry}"
  fi
  if ! grep -qx "Digest: ${digest}" "${workdir}/pull.log"; then
    cat "${workdir}/pull.log" >&2
    fail "the registry serves another digest than the recorded ${digest}"
  fi
  # Checks Chart.lock against Chart.yaml; the package must be the one with the recorded digest.
  "${helm}" dependency build "${chart}"
  cmp "${workdir}/vilna-service-${version}.tgz" "${chart}/charts/vilna-service-${version}.tgz" ||
    fail 'helm dependency build fetched another package than the recorded digest'
fi

# Everything that the platform must allow first and everything that is off by default, so that no
# template is left unrendered by the checks.
cat >"${workdir}/everything.yaml" <<'YAML'
platformGrants: { endpointSlices: true }
clientAddress: { header: CF-Connecting-IP, trustedCidrs: [10.42.0.0/16] }
serviceAccounts:
  principals:
    example: { namespace: example, serviceAccount: drill, role: policy-drill }
jwt:
  publicKeys: "-----BEGIN PUBLIC KEY-----\nMIIB\n-----END PUBLIC KEY-----\n"
accessLog: { queryLogin: { username: iam-control, secret: iam-control-logs } }
testTraffic:
  enabled: true
  tokens: { verify-shadow: { current: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa } }
  syntheticAccounts: { example: [service:example] }
bootstrap:
  adminUserId: 00000000-0000-4000-8000-000000000000
  iamHost: iam.example.com
YAML

output="${CHART_OUTPUT_DIR:-${workdir}/render}"
mkdir -p "${output}"

# Sets `values` and `namespace` for one environment. The digest stands in for the one of a release.
use_environment() {
  namespace=api-gateway
  kafka_namespace=kafka
  if [[ "$1" != prod ]]; then
    namespace+="-$1"
    kafka_namespace+="-$1"
  fi
  values=(-f "${chart}/values-$1.yaml" --set "vilna-service.image.digest=sha256:$(printf 'ab%.0s' {1..32})")
}

if wants render && [[ -z "${CHART_ADMISSION_CHECKER:-}" ]]; then
  [[ "${CI:-}" != true ]] || fail 'CHART_ADMISSION_CHECKER is required in CI'
  echo 'SKIPPED: the admission check, CHART_ADMISSION_CHECKER is not set'
fi

if wants test; then
  # helm-unittest reads the tests from the chart; the packaged chart leaves them out.
  "${helm}" unittest "${chart}"
fi

for environment in test prod; do
  use_environment "${environment}"
  for extra in '' everything; do
    render="${output}/${environment}${extra:+-${extra}}.yaml"
    arguments=("${values[@]}")
    [[ -z "${extra}" ]] || arguments+=(-f "${workdir}/${extra}.yaml")
    if wants lint; then
      "${helm}" lint --strict "${chart}" --namespace "${namespace}" "${arguments[@]}"
    fi
    if wants render || wants rules; then
      "${helm}" template api-gateway "${chart}" --namespace "${namespace}" "${arguments[@]}" >"${render}"
    fi
    if wants render && [[ -n "${CHART_ADMISSION_CHECKER:-}" ]]; then
      "${python}" "${CHART_ADMISSION_CHECKER}" check "${render}" --namespace "${namespace}"
      echo "ok  ${environment}${extra:+ with ${extra}} passes the admission rules"
    fi
  done
  # The second Application of the platform installs the same chart in the namespace of Kafka.
  if wants lint; then
    "${helm}" lint --strict "${chart}" --namespace "${kafka_namespace}" "${values[@]}"
  fi
  if wants render; then
    render="${output}/${environment}-kafka.yaml"
    "${helm}" template api-gateway "${chart}" --namespace "${kafka_namespace}" "${values[@]}" >"${render}"
    if [[ -n "${CHART_ADMISSION_CHECKER:-}" ]]; then
      "${python}" "${CHART_ADMISSION_CHECKER}" check "${render}" --namespace "${kafka_namespace}"
      echo "ok  the Kafka declaration of ${environment} passes the admission rules"
    fi
  fi
done

if wants rules; then
  mkdir "${workdir}/rules"
  cp "${source_chart}/tests/rules/alerts.yaml" "${workdir}/rules/"
  "${python}" -I - "${output}/prod-everything.yaml" "${workdir}/rules/rules.yaml" "${root_dir}/docs/alerts.md" \
    "${source_chart}/dashboards/iam-gateway.yaml" "${root_dir}/docs/operations.md" <<'PYTHON'
import re
import sys

import yaml

render, target, runbook, dashboard, metrics = sys.argv[1:]
with open(render, encoding="utf-8") as file:
    groups = [
        group
        for document in yaml.safe_load_all(file)
        if document and document["kind"] == "PrometheusRule"
        for group in document["spec"]["groups"]
    ]
rules = [rule for group in groups for rule in group["rules"]]
if not rules:
    sys.exit("test-chart: the prod render has no alert rule")
with open(runbook, encoding="utf-8") as file:
    headings = {match.lower() for match in re.findall(r"^## (\w+)$", file.read(), re.MULTILINE)}
with open(target.replace("rules.yaml", "alerts.yaml"), encoding="utf-8") as file:
    cases = [case for test in yaml.safe_load(file)["tests"] for case in test["alert_rule_test"]]
problems = []
for name in sorted({rule["alert"] for rule in rules}):
    if name.lower() not in headings:
        problems.append(f"docs/alerts.md has no heading for the alert {name}")
    for fires in (True, False):
        if not any(case["alertname"] == name and bool(case["exp_alerts"]) == fires for case in cases):
            problems.append(f"{name} has no {'firing' if fires else 'quiet'} case in tests/rules/alerts.yaml")

# The queries of the dashboard become recording rules, so that vmalert-tool parses them.
with open(metrics, encoding="utf-8") as file:
    known = {"up", *re.findall(r"^\| `(\w+)` \| (?:counter|gauge|histogram|info)", file.read(), re.MULTILINE)}
with open(dashboard, encoding="utf-8") as file:
    panels = [panel for row in yaml.safe_load(file)["rows"] for panel in row["panels"]]
queries = [(panel["title"], query["expr"]) for panel in panels for query in panel["queries"]]
if not queries:
    problems.append("the dashboard has no query")
for title, expression in queries:
    names = set(re.findall(r"(\w+)\{", expression))
    if not names or expression.count('{namespace="NAMESPACE"') != expression.count("{"):
        problems.append(f"dashboard, {title}: every series needs the namespace NAMESPACE")
    for name in sorted({re.sub("_bucket$", "", name) for name in names} - known):
        problems.append(f"dashboard, {title}: docs/operations.md lists no metric {name}")
groups.append({"name": "dashboard", "rules": [
    {"record": f"dashboard:query{index}", "expr": expression.replace("NAMESPACE", "api-gateway")}
    for index, (_, expression) in enumerate(queries)
]})
if problems:
    sys.exit("test-chart: " + "\n".join(problems))
with open(target, "w", encoding="utf-8") as file:
    yaml.safe_dump({"groups": groups}, file)
PYTHON
  # The temporary directory is only readable for its owner, so the container runs as that user.
  "${docker}" run --rm --network none --read-only --tmpfs "/tmp:uid=$(id -u)" --user "$(id -u):$(id -g)" \
    -v "${workdir}/rules:/rules:ro" -w /tmp "${vmalert_tool}" \
    unittest --files=/rules/alerts.yaml --disableAlertgroupLabel
  echo 'ok  the alert rules fire and stay quiet as tested, and the dashboard asks for metrics that exist'
fi

echo "test-chart: ${mode} passed"
