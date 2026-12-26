# Runs once before the cluster tests: seeds the verify host with the script of the deployed verification, and registers
# the public host as an automated caller would, with the token of its ServiceAccount.

setup_suite() {
  # shellcheck source=tests/k3d/helper.bash
  source "${BATS_TEST_DIRNAME:-$(dirname "${BASH_SOURCE[0]}")}/helper.bash"
  cluster_setup || return 1
  k port-forward service/iam-control 18081:80 >/dev/null 2>&1 3>&- 4>&- &
  FORWARD=$!
  token "$ADMINISTRATOR" >"$STATE/administrator"
  eventually 20 curl --silent --output /dev/null http://localhost:18081/api/health || return 1
  VERIFY_DOMAIN=localhost VERIFY_HOST="$VERIFY_NAME" VERIFY_IAM_URL=http://localhost:18081 VERIFY_STUB_NAMESPACE=stub-test \
    VERIFY_ADMIN_TOKEN_FILE="$STATE/administrator" scripts/verify/seed.sh >"$STATE/seed.log" 2>&1 || { cat "$STATE/seed.log" >&2; return 1; }
  [ "$(register_public_host)" = 200 ] || { register_public_host >&2; return 1; }
}

teardown_suite() {
  [ -z "${FORWARD:-}" ] || kill "$FORWARD" 2>/dev/null || true
}
