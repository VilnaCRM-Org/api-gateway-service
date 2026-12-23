#!/usr/bin/env bash
# Check that the Kafka policy state equals the policy in PostgreSQL (Stories 5.4 and 16.18).
#
# Usage: scripts/drill/kafka-restore-check.sh [--scheduled]
# Without an option it only reads: it waits until `GET /api/policy-status` reports a published version equal to the
# committed one and every gateway pod at that version, with a freshness proof inside the hard bound.
# --scheduled is the weekly drill of the test cluster. It writes: it starts one policy resync, so it runs only with
# DRILL_ENVIRONMENT `test` or `local`, and never against a host outside those environments. In order it
#   1. records the end offset of every partition of EVENTS_TOPIC and starts one resync (POST /api/policy-resyncs);
#   2. waits for its bulk operation to reach `completed`, else it ends before it reads any version;
#   3. waits up to DRILL_HEAD_TIMEOUT for the `__head` version of POLICY_TOPIC, read from Kafka, to reach the
#      committed version;
#   4. runs the read-only check above;
#   5. waits for a fresh `iam.security_audit.anchored` event after the recorded offsets. It checks freshness only and
#      never says that an anchor was verified.
# The destructive drill with held anchors stays with a human (docs/operations.md).
#
# Reads: DRILL_IAM_URL (base URL of iam-control), DRILL_TOKEN_FILE (the bearer token, read again for every request
#   because a projected token rotates), DRILL_ENVIRONMENT (default prod, which refuses --scheduled), DRILL_KAFKA_READER
#   (default kafka-cli-reader.sh beside this script), POLICY_TOPIC, EVENTS_TOPIC and, in whole seconds,
#   DRILL_OPERATION_TIMEOUT (900), DRILL_HEAD_TIMEOUT (120), DRILL_PODS_TIMEOUT (120), DRILL_ANCHOR_TIMEOUT (720:
#   MAINTENANCE_INTERVAL and a margin), DRILL_POLL_INTERVAL (5) and DRILL_HARD_BOUND_MS (15000, FRESHNESS_HARD_BOUND).
# Prints one JSON line on standard output, the report; progress goes to standard error.
# Exit status: 0 passed; 1 the check failed (`result` in the report says why); 2 usage, configuration or tool error.
set -euo pipefail

usage() { echo "usage: scripts/drill/kafka-restore-check.sh [--scheduled]" >&2; }
log() { echo "kafka-restore-check.sh: $*" >&2; }
refuse() { log "$*"; exit 2; }

scheduled=false
case "$#:${1:-}" in
  0:) ;;
  1:--scheduled) scheduled=true ;;
  1:-h | 1:--help) usage; exit 0 ;;
  *) usage; exit 2 ;;
esac

for tool in curl jq; do command -v "$tool" >/dev/null || refuse "$tool is required"; done
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
iam_url="${DRILL_IAM_URL:-}"
token_file="${DRILL_TOKEN_FILE:-}"
environment="${DRILL_ENVIRONMENT:-prod}"
reader="${DRILL_KAFKA_READER:-${here}/kafka-cli-reader.sh}"
policy_topic="${POLICY_TOPIC:-iam.policy.state.v1}"
events_topic="${EVENTS_TOPIC:-iam.events.v1}"
operation_timeout="${DRILL_OPERATION_TIMEOUT:-900}"
head_timeout="${DRILL_HEAD_TIMEOUT:-120}"
pods_timeout="${DRILL_PODS_TIMEOUT:-120}"
anchor_timeout="${DRILL_ANCHOR_TIMEOUT:-720}"
poll_interval="${DRILL_POLL_INTERVAL:-5}"
hard_bound_ms="${DRILL_HARD_BOUND_MS:-15000}"
for number in "$operation_timeout" "$head_timeout" "$pods_timeout" "$anchor_timeout" "$poll_interval" "$hard_bound_ms"; do
  [[ "$number" =~ ^[1-9][0-9]*$ ]] || refuse "a timeout, the interval and the bound are positive whole numbers, not '${number}'"
done
[[ "$iam_url" =~ ^https?://([a-z0-9.-]+)(:[0-9]+)?$ ]] || refuse "DRILL_IAM_URL is not a base URL such as http://iam-control.api-gateway-test.svc"
iam_host="${BASH_REMATCH[1]}"
[ -r "$token_file" ] || refuse "DRILL_TOKEN_FILE does not name a readable file"

if [ "$scheduled" = true ]; then
  # Two independent conditions: the declared environment and the host itself.
  case "$environment" in
    local) [[ "$iam_host" =~ ^(localhost|127\.0\.0\.1)$ ]] || refuse "--scheduled in 'local' accepts a loopback host only, not ${iam_host}" ;;
    test) [[ "$iam_host" =~ ^[a-z0-9-]+\.api-gateway-test(\.svc(\.cluster\.local)?)?$ ]] || refuse "--scheduled in 'test' accepts a Service of the namespace api-gateway-test only, not ${iam_host}" ;;
    *) refuse "--scheduled writes, so DRILL_ENVIRONMENT must be 'test' or 'local', not '${environment}'" ;;
  esac
  [ -x "$reader" ] || refuse "DRILL_KAFKA_READER does not name an executable: ${reader}"
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
started="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
start_seconds="$SECONDS"
committed=null head=null operation_id="" pods='[]' anchor=not_checked anchor_offset=null anchor_time=null

# finish <result>: prints the report and ends with 0 for `passed`, else with 1.
finish() {
  jq -nc --arg result "$1" --arg startedAt "$started" --argjson windowSeconds "$((SECONDS - start_seconds))" \
    --argjson scheduled "$scheduled" --argjson committed "$committed" --argjson head "$head" --argjson pods "$pods" \
    --arg operation "$operation_id" --arg anchor "$anchor" --argjson offset "$anchor_offset" --argjson time "$anchor_time" \
    '{drill: "kafka-state-check", result: $result, scheduled: $scheduled, startedAt: $startedAt,
      windowSeconds: $windowSeconds, committedVersion: $committed, headVersion: $head,
      versionGap: (if $committed != null and $head != null then $committed - $head else null end),
      pods: $pods, bulkOperationId: (if $operation == "" then null else $operation end),
      anchor: {freshness: $anchor, offset: $offset, timestampMs: $time}}'
  [ "$1" = passed ] || exit 1
  exit 0
}

# request <method> <path> [body]: the body of a 2xx answer in $workdir/body, its headers in $workdir/headers.
# Returns 1 for every other answer. The token goes through a file, so no process list shows it.
request() {
  local method="$1" path="$2" status data=()
  (umask 077; printf 'Authorization: Bearer %s\n' "$(cat "$token_file")" >"$workdir/authorization")
  [ $# -lt 3 ] || data=(--header 'Content-Type: application/json' --header "Idempotency-Key: ${idempotency_key}" --data "$3")
  status="$(curl --silent --show-error --max-time 30 --request "$method" --header "@${workdir}/authorization" \
    --dump-header "$workdir/headers" --output "$workdir/body" --write-out '%{http_code}' "${data[@]}" "${iam_url}${path}")" || return 1
  [[ "$status" == 2?? ]] || { log "${method} ${path} answered ${status}"; return 1; }
}

# The read-only check: published equals committed, and every pod is at that version with a fresh proof.
check_versions() {
  local deadline=$((SECONDS + pods_timeout)) reason=status_unavailable
  while true; do
    if request GET /api/policy-status &&
      jq -e '(.committedVersion | type) == "number" and (.pods | type) == "array"' "$workdir/body" >/dev/null 2>&1; then
      committed="$(jq -c .committedVersion "$workdir/body")"
      pods="$(jq -c '[.pods[] | {name, appliedVersion, proofAgeMs}]' "$workdir/body")"
      # In the read-only mode the published version is the only view of the topic; --scheduled read Kafka itself.
      [ "$scheduled" = true ] || head="$(jq -c .publishedVersion "$workdir/body")"
      if ! jq -e '.publishedVersion == .committedVersion' "$workdir/body" >/dev/null; then
        reason=version_gap
      elif jq -e '.pods | length == 0' "$workdir/body" >/dev/null; then
        reason=no_pods
      elif jq -e --argjson bound "$hard_bound_ms" '.committedVersion as $version
          | all(.pods[]; .appliedVersion == $version and .proofAgeMs != null and .proofAgeMs <= $bound)' "$workdir/body" >/dev/null; then
        return 0
      else
        reason=pods_behind
      fi
    fi
    [ "$SECONDS" -lt "$deadline" ] || finish "$reason"
    sleep "$poll_interval"
  done
}

if [ "$scheduled" = false ]; then
  check_versions
  finish passed
fi

"$reader" end-offsets "$events_topic" >"$workdir/offsets" || refuse "the end offsets of ${events_topic} cannot be read"
[ -s "$workdir/offsets" ] || refuse "${events_topic} has no partition"

idempotency_key="state-drill-$(date -u +%Y%m%dT%H%M%SZ)-$$"
log "starting one policy resync"
request POST /api/policy-resyncs '{"reason":"Scheduled Kafka policy-state drill (Story 16.18)."}' || finish resync_refused
operation_id="$(grep -i '^location:' "$workdir/headers" | sed -n -E 's#^[^:]*:[[:space:]]*(https?://[^/]+)?/api/bulk-operations/([0-9a-f-]{36})[[:space:]]*$#\2#p' | head -n 1 || true)"
[ -n "$operation_id" ] || finish resync_without_location

deadline=$((SECONDS + operation_timeout))
while true; do
  status=unknown
  ! request GET "/api/bulk-operations/${operation_id}" || status="$(jq -r '.status // "unknown"' "$workdir/body" 2>/dev/null || echo unknown)"
  [ "$status" != completed ] || break
  [ "$status" != failed ] || finish resync_failed
  [ "$SECONDS" -lt "$deadline" ] || finish resync_not_completed
  sleep "$poll_interval"
done
log "the bulk operation ${operation_id} completed"

# The relay may publish the last chunk after the operation completed, hence the bounded wait.
deadline=$((SECONDS + head_timeout))
while true; do
  if request GET /api/policy-status && committed="$(jq -ec '.committedVersion | numbers' "$workdir/body" 2>/dev/null)"; then
    head="$("$reader" head-version "$policy_topic")" || head=null
    [[ "$head" =~ ^[0-9]+$ ]] || head=null
    [ "$head" != "$committed" ] || break
  else
    committed=null
  fi
  [ "$SECONDS" -lt "$deadline" ] || finish version_gap
  sleep "$poll_interval"
done
log "__head is at the committed version ${committed}"

check_versions

deadline=$((SECONDS + anchor_timeout))
while true; do
  # One line `<offset> <timestamp in ms>` when an anchor event lies at or after the recorded offsets.
  found="$("$reader" anchor-since "$events_topic" "$workdir/offsets")" || found=""
  if [[ "$found" =~ ^([0-9]+)\ ([0-9]+)$ ]]; then
    anchor=fresh anchor_offset="${BASH_REMATCH[1]}" anchor_time="${BASH_REMATCH[2]}"
    finish passed
  fi
  if [ "$SECONDS" -ge "$deadline" ]; then
    anchor=anchor_stale
    finish anchor_stale
  fi
  sleep "$poll_interval"
done
