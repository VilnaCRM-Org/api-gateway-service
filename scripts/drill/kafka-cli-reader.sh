#!/usr/bin/env bash
# Read what the state drill needs from Kafka with the broker's own command-line tools (Story 16.18). It only reads:
# every consumer is assigned to a partition, so no group is joined and no offset is committed.
#
# Usage: scripts/drill/kafka-cli-reader.sh end-offsets <topic>
#        scripts/drill/kafka-cli-reader.sh head-version <state topic>
#        scripts/drill/kafka-cli-reader.sh anchor-since <events topic> <file with the output of end-offsets>
# end-offsets prints `<topic>:<partition>:<offset>` for each partition. head-version prints the `iam-version` of the
# newest `__head` record. anchor-since prints `<offset> <timestamp in ms>` of the first
# `iam.security_audit.anchored` event at or after the given offsets, and nothing when there is none.
# Reads KAFKA_BOOTSTRAP_SERVERS, KAFKA_BIN (default /opt/kafka/bin), KAFKA_CLIENT_CONFIG (a client properties file,
# mounted from a Secret, for a listener with TLS and SASL) and KAFKA_READ_IDLE_MS (default 10000: a read ends when no
# record arrived for that long).
# Exit status: 0; 1 Kafka cannot be read; 2 usage or configuration error.
set -euo pipefail

usage() {
  sed -n '5,7s/^# //p' "${BASH_SOURCE[0]}" >&2
  exit 2
}

bin="${KAFKA_BIN:-/opt/kafka/bin}"
bootstrap="${KAFKA_BOOTSTRAP_SERVERS:-}"
idle_ms="${KAFKA_READ_IDLE_MS:-10000}"
[ $# -ge 2 ] || usage
[ -n "$bootstrap" ] || { echo "kafka-cli-reader.sh: KAFKA_BOOTSTRAP_SERVERS is not set" >&2; exit 2; }
[[ "$2" =~ ^[A-Za-z0-9._-]+$ ]] || usage
command -v jq >/dev/null || { echo "kafka-cli-reader.sh: jq is required" >&2; exit 2; }
command="$1" topic="$2"
errors="$(mktemp)"
trap 'rm -f "$errors"' EXIT

offsets() {
  local options=()
  [ -z "${KAFKA_CLIENT_CONFIG:-}" ] || options=(--command-config "$KAFKA_CLIENT_CONFIG")
  "$bin/kafka-get-offsets.sh" --bootstrap-server "$bootstrap" "${options[@]}" --topic "$topic" --time "$1" 2>"$errors" ||
    { cat "$errors" >&2; return 1; }
}

# consume <partition> <offset> <print the value: true or false>: one line per record, its fields separated by tabs:
# `<CreateTime or LogAppendTime>:<ms>`, `Offset:<n>`, the headers, the key and, on demand, the value.
consume() {
  local options=() status=0
  [ -z "${KAFKA_CLIENT_CONFIG:-}" ] || options=(--command-config "$KAFKA_CLIENT_CONFIG")
  "$bin/kafka-console-consumer.sh" --bootstrap-server "$bootstrap" "${options[@]}" --topic "$topic" \
    --partition "$1" --offset "$2" --timeout-ms "$idle_ms" --isolation-level read_committed \
    --formatter-property print.timestamp=true --formatter-property print.offset=true \
    --formatter-property print.headers=true --formatter-property print.key=true \
    --formatter-property print.value="$3" 2>"$errors" || status=$?
  # The idle time-out is how a bounded read ends; the tool reports it as an error.
  if { [ "$status" -ne 0 ] && ! grep -q 'TimeoutException' "$errors"; } ||
    grep -Eq 'could not be established|authentication failed|AuthorizationException' "$errors"; then
    cat "$errors" >&2
    return 1
  fi
}

case "$command:$#" in
  end-offsets:2) offsets -1 ;;
  head-version:2)
    records="$(consume 0 earliest false)"
    awk -F '\t' '$4 == "__head" { version = ""; count = split($3, headers, ",")
        for (i = 1; i <= count; i++) if (headers[i] ~ /^iam-version:[0-9]+$/) version = substr(headers[i], 13) }
      END { if (version == "") exit 1; print version }' <<<"$records" ||
      { echo "kafka-cli-reader.sh: ${topic} holds no __head record with a version" >&2; exit 1; }
    ;;
  anchor-since:3)
    [ -r "$3" ] || usage
    while IFS=: read -r _ partition offset; do
      [[ "$partition" =~ ^[0-9]+$ && "$offset" =~ ^[0-9]+$ ]] || usage
      records="$(consume "$partition" "$offset" true)"
      # The type of an event is a member of its JSON value (event_encoding.rs), not a header. Another value is skipped.
      found="$(jq -Rnr 'first(inputs | split("\t") | select((.[4] // "" | try (fromjson | .type) catch null)
          == "iam.security_audit.anchored") | "\(.[1] | ltrimstr("Offset:")) \(.[0] | sub("^[A-Za-z]+:"; ""))")' <<<"$records")"
      if [ -n "$found" ]; then
        echo "$found"
        exit 0
      fi
    done <"$3"
    ;;
  *) usage ;;
esac
