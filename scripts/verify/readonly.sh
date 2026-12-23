#!/usr/bin/env bash
# Read-only checks of a gateway, safe against production (Stories 16.11 and 16.14, T16.14.5).
#
# Usage: scripts/verify/readonly.sh request <GET|HEAD> <path> <status> [<marker>]
#        scripts/verify/readonly.sh probes <file>
#        scripts/verify/readonly.sh chain <host:port> <server name> <certificate file>
# request sends one request to VERIFY_BASE_URL and compares the status and the marker: `header:<name>` (present) or
#   `body:<text>` (contained). It sends no credential and follows no redirect.
# probes runs `request` for every entry of a JSON array of {method (default GET), path, status, marker}. All entries
#   are checked before the first request is sent; an empty list is an error, so a probe run never passes vacuously.
# chain compares the leaf certificate of a TLS listener with the first certificate of <certificate file> (the public
#   `tls.crt`, never the key).
# Every other method, and every path of the IAM management API, is refused before anything is sent. VERIFY_BASE_URL
# must not name iam-control either. VERIFY_HOST, when set, is sent as the Host header (an in-cluster Service URL).
# Exit status: 0; 1 a check failed; 2 refused, usage or tool error.
set -euo pipefail

refuse() { echo "readonly.sh: refused: $*" >&2; exit 2; }
failed() { echo "readonly.sh: failed: $*" >&2; }
usage() { sed -n '4,6s/^# //p' "${BASH_SOURCE[0]}" >&2; exit 2; }

# The first segments below /api that the management API owns: the paths of .github/openapi-spec/spec.yaml. The test
# suite tests/delivery/verify_scripts.bats compares the list with that file.
MANAGEMENT="access-decisions access-validations bulk-operations example_api_resources global-token-cutoffs
  graphql-permissions graphql-specs health openapi-specs policy-resyncs policy-status policy-versions rate-policies
  rest-permissions roles route-configurations routes security-audit-events session-revocations subgraphs
  token-resolutions trusted-documents upstreams user-roles users"

# check_request <method> <path> <status> <marker>: refuses what must never be sent.
check_request() {
  local segment
  case "$1" in GET | HEAD) ;; *) refuse "the method '$1': only GET and HEAD are read-only" ;; esac
  # One spelling per path: no query, no percent-encoding, no dot segment and no empty segment.
  [[ "$2" =~ ^(/[A-Za-z0-9_~.-]+)+/?$|^/$ ]] || refuse "the path '$2'"
  [[ ! "$2" =~ (^|/)\.\.?(/|$) ]] || refuse "the path '$2'"
  segment="$(tr '[:upper:]' '[:lower:]' <<<"$2" | sed -n -E 's#^/api/([^/]+).*#\1#p')"
  if [ -n "$segment" ] && [[ " $(tr -s '[:space:]' ' ' <<<"$MANAGEMENT") " == *" ${segment} "* ]]; then
    refuse "the path '$2' belongs to the management API"
  fi
  [[ "$3" =~ ^[1-5][0-9][0-9]$ ]] || refuse "the expected status '$3'"
  [[ -z "$4" || "$4" =~ ^(header:[A-Za-z0-9-]+|body:.+)$ ]] || refuse "the marker '$4'"
  [ "$1:${4%%:*}" != HEAD:body ] || refuse "a HEAD request has no body to look at"
}

check_base() {
  command -v curl >/dev/null || refuse "curl is required"
  [[ "${VERIFY_BASE_URL:-}" =~ ^https?://([a-z0-9.-]+)(:([0-9]{1,5}))?$ ]] || refuse "VERIFY_BASE_URL is not a base URL"
  [[ "${BASH_REMATCH[1]}" != *iam-control* && "${BASH_REMATCH[3]}" != 8081 ]] || refuse "VERIFY_BASE_URL names the control plane"
  [[ -z "${VERIFY_HOST:-}" || "$VERIFY_HOST" =~ ^[a-z0-9.-]+$ ]] || refuse "VERIFY_HOST"
}

# send_request <method> <path> <status> <marker>: one request; returns 1 when the answer differs.
send_request() {
  local options=(--silent --show-error --max-time 15 --path-as-is --proto '=http,https' --write-out '%{http_code}'
    --dump-header "$workdir/headers" --output "$workdir/body") status
  if [ "$1" = HEAD ]; then options+=(--head); fi
  [ -z "${VERIFY_HOST:-}" ] || options+=(--header "Host: ${VERIFY_HOST}")
  status="$(curl "${options[@]}" "${VERIFY_BASE_URL}$2")" || { failed "$1 $2 got no answer"; return 1; }
  [ "$status" = "$3" ] || { failed "$1 $2 answered ${status}, expected $3"; return 1; }
  case "$4" in
    header:*) grep -iq "^${4#header:}:" "$workdir/headers" || { failed "$1 $2 has no header ${4#header:}"; return 1; } ;;
    body:*) grep -Fq -- "${4#body:}" "$workdir/body" || { failed "$1 $2 lacks the marker in its body"; return 1; } ;;
  esac
  echo "readonly.sh: $1 $2 answered ${status}"
}

fingerprint() { openssl x509 -noout -fingerprint -sha256 2>/dev/null; }

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
case "${1:-}:$#" in
  request:4 | request:5)
    check_base
    check_request "$2" "$3" "$4" "${5:-}"
    send_request "$2" "$3" "$4" "${5:-}"
    ;;
  probes:2)
    command -v jq >/dev/null || refuse "jq is required"
    check_base
    jq -e 'type == "array" and length > 0 and all(.[]; type == "object" and (.path | type) == "string"
        and (.status | type) == "number" and ((.marker // "") | type) == "string"
        and ([.method // "GET", .path, .marker // ""] | all(test("[\u0000-\u001f]") | not)))' "$2" >/dev/null 2>&1 ||
      refuse "$2 is no list of probes"
    # The unit separator keeps an empty last field.
    jq -r '.[] | [.method // "GET", .path, (.status | tostring), .marker // ""] | join("\u001f")' "$2" >"$workdir/probes"
    while IFS=$'\037' read -r method path status marker; do
      check_request "$method" "$path" "$status" "$marker"
    done <"$workdir/probes"
    result=0
    while IFS=$'\037' read -r method path status marker; do
      send_request "$method" "$path" "$status" "$marker" </dev/null || result=1
    done <"$workdir/probes"
    exit "$result"
    ;;
  chain:4)
    command -v openssl >/dev/null || refuse "openssl is required"
    [[ "$2" =~ ^[a-z0-9.-]+:[0-9]{1,5}$ && "$3" =~ ^[a-z0-9.-]+$ ]] || usage
    expected="$(fingerprint <"$4")" || refuse "$4 holds no certificate"
    served="$(openssl s_client -connect "$2" -servername "$3" </dev/null 2>/dev/null | fingerprint)" ||
      { failed "no TLS handshake with $2"; exit 1; }
    [ "$served" = "$expected" ] || { failed "$2 serves another certificate than $4"; exit 1; }
    echo "readonly.sh: $2 serves the expected certificate"
    ;;
  *) usage ;;
esac
