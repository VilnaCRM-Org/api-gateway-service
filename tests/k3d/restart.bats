#!/usr/bin/env bats
# A steady load through the tunnel and the edge while pods go away (Stories 16.9 and 16.17). The load script is the one
# for a deployed gateway. The requests pass the edge, which turns a lost connection to a pod into a 5xx, so here
# (VERIFY_STRICT) every answer has to be 200.

load helper

setup() { cluster_setup; }

setup_file() {
  cluster_setup
  tar --create --directory tests/Load verify utils | kubectl --namespace cloudflared exec --stdin deployment/tunnel --container k6 -- tar x -C /tmp
  # Two replicas, as in production.
  scripts/ci/k3d.sh install --values tests/k3d/values.yaml --set vilna-service.replicas=2,capacity.memoryRequestsMi=1024,capacity.cpuRequestsMilli=1000 >&3
}
# One replica again: the quota has no room for the pod of another suite beside two.
teardown_file() { scripts/ci/k3d.sh install --values tests/k3d/values.yaml >&3; }

# load_start <seconds> [<variable=value>...]: starts the load in the background; load_finish waits for it in the same
# shell, so neither runs under `run`.
load_start() {
  local duration="$1"
  shift
  kubectl --namespace cloudflared exec deployment/tunnel --container k6 -- env VERIFY_BASE_URL=http://traefik.edge.svc \
    VERIFY_HOST=api.vilnacrmtest.com "VERIFY_TOKEN=$(token verify-reader)" VERIFY_RATE=50 VERIFY_STRICT=true "VERIFY_DURATION=${duration}s" "$@" \
    k6 run --no-usage-report --quiet /tmp/verify/rolling-restart.js >"$BATS_TEST_TMPDIR/k6.log" 2>&1 3>&- 4>&- &
  load_process=$!
  sleep 3
}
load_finish() {
  local status=0
  wait "$load_process" || status=$?
  # Bats shows it when the test fails.
  cat "$BATS_TEST_TMPDIR/k6.log"
  return "$status"
}

restart() {
  local before
  before="$(k get pods --selector app.kubernetes.io/name=iam-gateway --output name)"
  k patch rollout iam-gateway --type merge --patch "{\"spec\":{\"restartAt\":\"$(date -u +%Y-%m-%dT%H:%M:%SZ)\"}}" >/dev/null
  # shellcheck disable=SC2329 # `eventually` calls it
  replaced() {
    local now
    now="$(k get pods --selector app.kubernetes.io/name=iam-gateway --field-selector status.phase=Running --output name)" && [ -n "$now" ] || return 1
    ! grep -qxFf <(printf '%s\n' "$before") <<<"$now"
  }
  eventually 270 replaced
}

@test "a rolling restart loses no accepted request" {
  load_start 280
  run restart
  assert_success
  load_finish
}

@test "a deleted gateway pod is not an outage" {
  load_start 30 VERIFY_FRESH_CONNECTIONS=true
  k delete "$(k get pods --selector app.kubernetes.io/name=iam-gateway --output name | head -n 1)" --wait=false
  load_finish
}
