#!/usr/bin/env bash
# The test-route guard (Story 16.14, T16.14.3): nothing that writes to a deployed gateway starts before it passes.
#
# Usage: scripts/verify/guard.sh [<route set file>...]
# Passes only when all of this holds:
#   - VERIFY_DOMAIN is `vilnacrmtest.com`, or `localhost` for a local cluster; the production domain is not a choice;
#   - VERIFY_HOST is `verify.<VERIFY_DOMAIN>`, the one host whose routes the suites may write;
#   - VERIFY_IAM_URL, the management API that receives the writes, and VERIFY_DECISION_URL, when set, name a Service of
#     the namespace `api-gateway-test`, or a loopback host together with the domain `localhost`;
#   - VERIFY_BASE_URL, when set, names VERIFY_HOST, a Service of `api-gateway-test` or, locally, a loopback host;
#   - every route set file is `{"host": ..., "routes": [...]}` with VERIFY_HOST and at least one route.
# Exit status: 0; 2 refused, usage or tool error. It sends no request.
set -euo pipefail

refuse() { echo "guard.sh: refused: $*" >&2; exit 2; }

command -v jq >/dev/null || refuse "jq is required"
domain="${VERIFY_DOMAIN:-}"
host="${VERIFY_HOST:-}"
case "$domain" in
  vilnacrmtest.com | localhost) ;;
  *) refuse "VERIFY_DOMAIN must be vilnacrmtest.com or localhost, not '${domain}'" ;;
esac
[ "$host" = "verify.${domain}" ] || refuse "VERIFY_HOST must be verify.${domain}, not '${host}'"

# host_of <variable> <url>: the host of an http(s) URL without user information, query or fragment.
host_of() {
  [[ "$2" =~ ^https?://([a-z0-9.-]+)(:[0-9]{1,5})?(/[A-Za-z0-9._/-]*)?$ ]] || refuse "$1 is not a plain http(s) URL"
  printf '%s' "${BASH_REMATCH[1]}"
}

# in_test_environment <host>: a Service of the test namespace, or a loopback host of a local run.
in_test_environment() {
  [[ "$1" =~ ^[a-z0-9-]+\.api-gateway-test(\.svc(\.cluster\.local)?)?$ ]] && return 0
  [[ "$domain" = localhost && "$1" =~ ^(localhost|127\.0\.0\.1)$ ]]
}

[ -n "${VERIFY_IAM_URL:-}" ] || refuse "VERIFY_IAM_URL is not set"
for variable in VERIFY_IAM_URL VERIFY_DECISION_URL; do
  [ -n "${!variable:-}" ] || continue
  target="$(host_of "$variable" "${!variable}")"
  in_test_environment "$target" || refuse "${variable} names ${target}, which is not in the test environment"
done
if [ -n "${VERIFY_BASE_URL:-}" ]; then
  target="$(host_of VERIFY_BASE_URL "$VERIFY_BASE_URL")"
  [ "$target" = "$host" ] || in_test_environment "$target" || refuse "VERIFY_BASE_URL names ${target}, which is not in the test environment"
  # A public address gets the tokens of the verification, so never in clear text.
  [[ "$target" != "$host" || "$domain" = localhost || "$VERIFY_BASE_URL" == https://* ]] || refuse "VERIFY_BASE_URL must use https for ${host}"
fi

for file in "$@"; do
  [ -r "$file" ] || refuse "cannot read ${file}"
  jq -e --arg host "$host" '.host == $host and (.routes | type == "array" and length > 0)
      and all(.routes[]; type == "object" and ((has("host") | not) or .host == $host))' "$file" >/dev/null 2>&1 ||
    refuse "${file} is no route set of ${host}"
done
echo "guard.sh: ${host} is a test host"
