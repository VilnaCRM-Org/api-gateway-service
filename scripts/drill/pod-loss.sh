#!/usr/bin/env bash
# Delete one of several pods while a load runs (Story 16.17): the gateway, the edge or the tunnel.
#
# Usage: scripts/drill/pod-loss.sh <namespace> <label selector> -- <load command> [<argument>...]
# The load command judges the requests by its exit status, for example `k6 run tests/Load/verify/rolling-restart.js`,
# and has to run for longer than DRILL_SETTLE. In order the drill
#   1. refuses any cluster but the one of the test environment: DRILL_ENVIRONMENT has to be `test` or `local`, and the
#      cluster of the current context has the namespace `api-gateway-test` and not `api-gateway`;
#   2. refuses fewer than two ready pods, because the loss of the only one is an outage and proves nothing;
#   3. starts the load, waits DRILL_SETTLE and deletes one ready pod;
#   4. waits for the end of the load, and up to DRILL_RECOVERY_TIMEOUT for as many ready pods as before.
#
# Reads: DRILL_ENVIRONMENT (default prod, which is refused) and, in whole seconds, DRILL_SETTLE (5) and
#   DRILL_RECOVERY_TIMEOUT (120).
# Prints one JSON line on standard output, the report; the output of the load and the progress go to standard error.
# Exit status: 0 passed; 1 the drill failed (`result` in the report says why); 2 refused, usage or tool error.
set -euo pipefail

log() { echo "pod-loss.sh: $*" >&2; }
refuse() { log "refused: $*"; exit 2; }

if [ $# -lt 4 ] || [ "$3" != -- ]; then
  echo "usage: scripts/drill/pod-loss.sh <namespace> <label selector> -- <load command> [<argument>...]" >&2
  exit 2
fi
namespace="$1" selector="$2"
shift 3
for tool in kubectl jq; do command -v "$tool" >/dev/null || refuse "$tool is required"; done
settle="${DRILL_SETTLE:-5}"
recovery_timeout="${DRILL_RECOVERY_TIMEOUT:-120}"
for number in "$settle" "$recovery_timeout"; do
  [[ "$number" =~ ^[1-9][0-9]*$ ]] || refuse "a time is a positive whole number of seconds, not '${number}'"
done
case "${DRILL_ENVIRONMENT:-prod}" in
  test | local) ;;
  *) refuse "DRILL_ENVIRONMENT must be test or local" ;;
esac
namespaces="$(kubectl get namespaces --output name)" || refuse "the namespaces of the cluster cannot be read"
grep -qx namespace/api-gateway-test <<<"$namespaces" || refuse "this cluster has no namespace api-gateway-test"
! grep -qx namespace/api-gateway <<<"$namespaces" || refuse "this cluster has the namespace api-gateway of prod"

# ready_pods: the names of the pods that are ready and not on their way out.
ready_pods() {
  kubectl --namespace "$namespace" get pods --selector "$selector" --output json |
    jq --raw-output '.items[] | select(.metadata.deletionTimestamp == null)
      | select(any(.status.conditions[]?; .type == "Ready" and .status == "True")) | .metadata.name'
}

before="$(ready_pods)" || refuse "the pods of ${namespace} cannot be read"
count="$(grep -c . <<<"$before" || true)"
[ "$count" -ge 2 ] || refuse "${namespace} has ${count} ready pods for '${selector}', and the drill needs two"
pod="$(head -n 1 <<<"$before")"

# report <result> <seconds until recovery or null>
report() {
  jq --null-input --compact-output --arg result "$1" --arg namespace "$namespace" --arg pod "$pod" \
    --argjson readyBefore "$count" --argjson recoverySeconds "$2" --arg finishedAt "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    '{result: $result, namespace: $namespace, pod: $pod, readyBefore: $readyBefore, recoverySeconds: $recoverySeconds,
      finishedAt: $finishedAt}'
  [ "$1" = passed ] || exit 1
}

"$@" >&2 &
load=$!
trap 'kill "$load" 2>/dev/null || true' EXIT
sleep "$settle"
if ! kill -0 "$load" 2>/dev/null; then
  log "the load ended before a pod was deleted"
  report load_too_short null
fi
log "deleting ${pod}, one of ${count} ready pods"
deleted_at=$SECONDS
kubectl --namespace "$namespace" delete pod "$pod" --wait=false >&2 || report delete_failed null
if ! kill -0 "$load" 2>/dev/null; then
  log "the load ended while the pod was deleted"
  report load_too_short null
fi

recovered() {
  local now
  now="$(ready_pods)" && [ "$(grep -vcxF "$pod" <<<"$now")" -ge "$count" ]
}
recovery=null
while [ $((SECONDS - deleted_at)) -le "$recovery_timeout" ]; do
  if recovered; then
    recovery=$((SECONDS - deleted_at))
    break
  fi
  sleep 1
done
wait "$load" || report requests_failed "$recovery"
[ "$recovery" != null ] || report not_recovered null
report passed "$recovery"
