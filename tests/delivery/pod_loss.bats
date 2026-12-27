#!/usr/bin/env bats
# scripts/drill/pod-loss.sh (Story 16.17), against a stand-in for kubectl. tests/k3d/restart.bats runs it for real.

bats_require_minimum_version 1.8.0
load helper

setup() {
  delivery_setup
  export CLUSTER="${BATS_TEST_TMPDIR}/cluster" DRILL_ENVIRONMENT=test DRILL_SETTLE=1 DRILL_RECOVERY_TIMEOUT=2
  mkdir -p "$CLUSTER" "${BATS_TEST_TMPDIR}/bin"
  export PATH="${BATS_TEST_TMPDIR}/bin:$PATH"
  # Pods are the lines `<name> <ready> <leaving>`. A deleted pod is replaced at once by `new`, unless $CLUSTER/stuck is there.
  cat >"${BATS_TEST_TMPDIR}/bin/kubectl" <<'STUB'
#!/bin/sh
echo "$*" >>"$CLUSTER/calls"
case "$*" in
  'get namespaces --output name') cat "$CLUSTER/namespaces" ;;
  *' get pods '*)
    jq --raw-input --slurp '{items: [split("\n")[] | select(. != "") | split(" ")
      | {metadata: ({name: .[0]} + if .[2] == "yes" then {deletionTimestamp: "now"} else {} end),
         status: {conditions: [{type: "Ready", status: .[1]}]}}]}' "$CLUSTER/pods" ;;
  *' delete pod '*)
    [ ! -e "$CLUSTER/refuses" ] || exit 1
    sed -i "s/^$5 True no$/$5 True yes/" "$CLUSTER/pods"
    [ -e "$CLUSTER/stuck" ] || echo 'new True no' >>"$CLUSTER/pods" ;;
esac
STUB
  chmod +x "${BATS_TEST_TMPDIR}/bin/kubectl"
  printf 'namespace/%s\n' api-gateway-test edge >"$CLUSTER/namespaces"
  printf '%s\n' 'old False no' 'gone True yes' 'one True no' 'two True no' >"$CLUSTER/pods"
}

drill() { run --separate-stderr scripts/drill/pod-loss.sh edge app=traefik -- "$@"; }
field() { jq -r "$1" <<<"$output"; }
nothing_deleted() { ! grep -q ' delete ' "$CLUSTER/calls" 2>/dev/null; }

@test "one ready pod is deleted while the load runs, and the report says when the pods were back" {
  drill sleep 3
  assert_success
  [ "$(field '"\(.result) \(.namespace) \(.pod) \(.readyBefore)"')" = 'passed edge one 2' ]
  [ "$(field '.recoverySeconds < 3')" = true ]
  assert_equal "$(grep -c ' delete ' "$CLUSTER/calls")" 1
}

@test "a load that ends red makes the drill red" {
  drill sh -c 'sleep 3; exit 99'
  assert_failure 1
  assert_equal "$(field .result)" requests_failed
}

@test "a load that ends before the loss proves nothing" {
  drill true
  assert_failure 1
  assert_equal "$(field .result)" load_too_short
  nothing_deleted
}

@test "a pod that does not come back and a refused deletion are red" {
  touch "$CLUSTER/stuck"
  drill sleep 2
  assert_failure 1
  assert_equal "$(field .result)" not_recovered
  printf '%s\n' 'one True no' 'two True no' >"$CLUSTER/pods"
  touch "$CLUSTER/refuses"
  drill sleep 2
  assert_failure 1
  assert_equal "$(field .result)" delete_failed
}

@test "production, an unknown cluster and a single pod are refused before the load starts" {
  local load=(touch "$CLUSTER/loaded")
  DRILL_ENVIRONMENT=prod drill "${load[@]}"
  assert_failure 2
  unset DRILL_ENVIRONMENT
  drill "${load[@]}"
  assert_failure 2
  export DRILL_ENVIRONMENT=test
  echo namespace/api-gateway >>"$CLUSTER/namespaces"
  drill "${load[@]}"
  assert_failure 2
  echo namespace/edge >"$CLUSTER/namespaces"
  drill "${load[@]}"
  assert_failure 2
  echo namespace/api-gateway-test >"$CLUSTER/namespaces"
  printf '%s\n' 'old False no' 'gone True yes' 'one True no' >"$CLUSTER/pods"
  drill "${load[@]}"
  assert_failure 2
  DRILL_SETTLE=0 drill "${load[@]}"
  assert_failure 2
  run scripts/drill/pod-loss.sh edge app=traefik "${load[@]}"
  assert_failure 2
  [ ! -e "$CLUSTER/loaded" ]
  nothing_deleted
}
