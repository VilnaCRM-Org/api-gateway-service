#!/usr/bin/env bash
# Prove that the gateway sees the address of the client behind Cloudflare (Story 16.11, docs/operations.md).
#
# Usage: scripts/verify/client-address.sh <path>
# Sends two GET requests for <path> to VERIFY_BASE_URL (https://api.vilnacrm.com), without a credential:
#   1. a plain one: the access record must hold the network of the address that this machine has at the edge, which
#      <VERIFY_BASE_URL>/cdn-cgi/trace reports, or VERIFY_CLIENT_ADDRESS when it is set;
#   2. one with forged CF-Connecting-IP, X-Forwarded-For, X-Real-IP and Forwarded headers: either the edge refuses it
#      (403), or its record must hold the same network again and never that of the forged one.
# The gateway records only the network of an address (203.0.113.0/24 or 2001:db8:1::/48), and the log collector of the
# platform may shorten it further (203.0.x.x/24 or 2001:db8:x/48), so that is what the script compares. A record with a
# whole address fails. The networks of the machine and of the forged address differ, or the script refuses to run.
# The records are read by request id from the log store: VERIFY_LOGS_URL is a port-forward to VictoriaLogs, because the
# access-decision API does not return the client address. A denied request is always recorded, so <path> must be a route
# that refuses an anonymous call with 401 or 403. VERIFY_RECORD_TIMEOUT (default 60 seconds) bounds the wait.
# It writes nothing. Exit status: 0; 1 the address is wrong, spoofable or not recorded, so prod must not open (use the
# fallback of docs/operations.md); 2 usage or tool error.
set -euo pipefail

refuse() { echo "client-address.sh: $*" >&2; exit 2; }
failed() { echo "client-address.sh: failed: $*" >&2; exit 1; }
for tool in curl jq python3; do command -v "$tool" >/dev/null || refuse "$tool is required"; done
[ $# -eq 1 ] && [[ "$1" =~ ^(/[A-Za-z0-9_~.-]+)+$ ]] || refuse "usage: scripts/verify/client-address.sh <path>"
path="$1"
base="${VERIFY_BASE_URL:-}" logs="${VERIFY_LOGS_URL:-}" wait="${VERIFY_RECORD_TIMEOUT:-60}"
[[ "$base" =~ ^https?://[a-z0-9.-]+(:[0-9]+)?$ ]] || refuse "VERIFY_BASE_URL is not a base URL"
[[ "$logs" =~ ^https?://[a-z0-9.-]+(:[0-9]+)?$ ]] || refuse "VERIFY_LOGS_URL is not a base URL"
[[ "$wait" =~ ^[0-9]+$ ]] || refuse "VERIFY_RECORD_TIMEOUT is a number of seconds"
# A documentation address (RFC 5737), which no client can have.
FORGED=203.0.113.66

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
# An address in its one canonical spelling, or nothing.
canonical() { python3 -c 'import ipaddress, sys; print(ipaddress.ip_address(sys.argv[1]))' "$1" 2>/dev/null; }
# is_mine <recorded network>: it is the network of this machine, as the gateway writes it or in the form of the
# collector: the first two numbers of an IPv4 address, or the first two groups of an IPv6 address, with an x or two. A
# second group of zeros may be missing.
is_mine() {
  python3 - "$mine" "$1" <<'PY'
import ipaddress
import re
import sys

mine, seen = ipaddress.ip_address(sys.argv[1]), sys.argv[2].lower()
size = 24 if mine.version == 4 else 48
if seen == str(ipaddress.ip_network(f"{mine}/{size}", strict=False)):
    sys.exit(0)
if not seen.endswith(f"/{size}"):
    sys.exit(1)
seen = seen.removesuffix(f"/{size}")
if short := re.fullmatch(r"(\d{1,3}\.\d{1,3})\.x\.x", seen):
    sys.exit(mine.version != 4 or not str(mine).startswith(short[1] + "."))
if short := re.fullmatch(r"([0-9a-f]{1,4})(?::([0-9a-f]{1,4}))?:xx?", seen):
    groups = [int(group, 16) for group in mine.exploded.split(":")] if mine.version == 6 else []
    sys.exit(groups[:2] != [int(short[1], 16), int(short[2] or "0", 16)])
sys.exit(1)
PY
}

mine="${VERIFY_CLIENT_ADDRESS:-}"
[ -n "$mine" ] || mine="$(curl --silent --show-error --max-time 15 "${base}/cdn-cgi/trace" | sed -n 's/^ip=//p')" || true
mine="$(canonical "$mine")" || refuse "the edge does not report the address of this machine; set VERIFY_CLIENT_ADDRESS"
[[ "$mine" != "${FORGED%.*.*}".* ]] || refuse "this machine is in the network of the forged address, so a record proves nothing"

# ask [curl option...]: one request; its status is in $status and its id in $request.
ask() {
  local options=(--silent --show-error --max-time 15 --dump-header "$workdir/headers" --output /dev/null --write-out '%{http_code}')
  status="$(curl "${options[@]}" "$@" "${base}${path}")" || failed "${path} got no answer"
  request="$(tr -d '\r' <"$workdir/headers" | sed -n 's/^x-request-id: *//Ip' | tail -n 1)"
}

# recorded: the network of the client in the access record of $request.
recorded() {
  local deadline=$((SECONDS + wait)) found options=(--silent --show-error --fail --max-time 15 --output "$workdir/records")
  [[ "$request" =~ ^[A-Za-z0-9._-]{1,128}$ ]] || failed "an unusual request id"
  while true; do
    curl "${options[@]}" --data-urlencode "query=_time:15m _msg:\"${request}\"" "${logs}/select/logsql/query" || failed "the log store cannot be read"
    found="$(jq -nr --arg id "$request" 'first(inputs | ._msg | fromjson? | select(.request_id? == $id)) | .client_network // "none"' "$workdir/records")"
    [ -z "$found" ] || { printf '%s' "$found"; return 0; }
    [ "$SECONDS" -lt "$deadline" ] || failed "no access record of the request ${request} after ${wait} seconds"
    sleep 2
  done
}

ask
[[ "$status" == 401 || "$status" == 403 ]] || failed "${path} answered ${status} without a credential, expected 401 or 403"
[ -n "$request" ] || failed "the answer has no x-request-id, so it is not from the gateway"
seen="$(recorded)"
is_mine "$seen" || failed "the gateway recorded ${seen}, this machine is ${mine}"

ask --header "CF-Connecting-IP: ${FORGED}" --header "X-Forwarded-For: ${FORGED}" --header "X-Real-IP: ${FORGED}" --header "Forwarded: for=${FORGED}"
if [ -z "$request" ] && [ "$status" = 403 ]; then
  echo "client-address.sh: the gateway sees ${mine}, and the edge refuses a request with a forged address"
  exit 0
fi
[ -n "$request" ] || failed "the forged request answered ${status} without x-request-id"
seen="$(recorded)"
is_mine "$seen" || failed "a client can choose its address: the gateway recorded ${seen}"
echo "client-address.sh: the gateway sees ${mine}, also when the client sends a forged address"
