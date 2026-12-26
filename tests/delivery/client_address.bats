#!/usr/bin/env bats
# scripts/verify/client-address.sh against a stub that plays the edge, the gateway and the log store (Story 16.11).

load helper

setup() {
  delivery_setup
  stub_log="${BATS_TEST_TMPDIR}/requests"
  stub_url=''
}
teardown() { stop_stub; }

# environment <answers to the probe> <address in the first record> <address in the second record>
environment() {
  # A test starts several stubs in turn; the port of the one before must not be read again.
  rm -f "$BATS_TEST_TMPDIR/port"
  start_stub "$(jq -nc --argjson probe "$1" --arg first "$2" --arg second "$3" '
    def record($id; $address): {status: 200, body: ({_msg: ({request_id: $id, client_address: $address} | tojson)} | tojson)};
    {"GET /cdn-cgi/trace": [{status: 200, body: "fl=1\nip=2001:db8::1\nts=1\n"}], "GET /v1/items": $probe,
     "POST /select/logsql/query": [record("one"; $first), record("two"; $second)]}')"
  target "$stub_url"
  export VERIFY_LOGS_URL="$stub_url" VERIFY_RECORD_TIMEOUT=0
}
DENIED='[{"status":401,"headers":{"x-request-id":"one"}},{"status":401,"headers":{"x-request-id":"two"}}]'

@test "the recorded address is that of the machine, in whatever spelling, and a forged one is ignored" {
  environment "$DENIED" 2001:DB8:0:0:0:0:0:1 2001:db8::1
  run scripts/verify/client-address.sh /v1/items
  assert_success
  assert_output --partial 'the gateway sees 2001:db8::1, also when the client sends a forged address'
}

@test "the network that the collector keeps of an address is enough, and only the right one" {
  environment "$DENIED" 2001:db8:x 2001:db8:x
  run scripts/verify/client-address.sh /v1/items
  assert_success
  local seen
  for seen in 2001:db9:x 2001:x 20:01:x 203.0.x.x x; do
    stop_stub
    environment "$DENIED" "$seen" "$seen"
    run scripts/verify/client-address.sh /v1/items
    assert_failure 1
    assert_output --partial "the gateway recorded ${seen}"
  done
  stop_stub
  environment "$DENIED" 198.51.x.x 203.0.x.x
  VERIFY_CLIENT_ADDRESS=198.51.100.7 run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  assert_output --partial 'a client can choose its address'
  stop_stub
  # What the two rules of the collector leave of this address.
  environment "$DENIED" 2a01:4f8:xx 2a01:4f8:xx
  VERIFY_CLIENT_ADDRESS=2a01:4f8:c0c:1234::1 run scripts/verify/client-address.sh /v1/items
  assert_success
  # In the network of the forged address both answers would look the same.
  VERIFY_CLIENT_ADDRESS=203.0.5.6 run scripts/verify/client-address.sh /v1/items
  assert_failure 2
}

@test "an edge that refuses the forged request passes too" {
  environment '[{"status":401,"headers":{"x-request-id":"one"}},{"status":403}]' 2001:db8::1 unused
  run scripts/verify/client-address.sh /v1/items
  assert_success
  assert_output --partial 'the edge refuses'
}

@test "the address of a proxy, a missing address and a spoofable one each fail" {
  environment "$DENIED" 10.42.0.9 2001:db8::1
  run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  assert_output --partial 'the gateway recorded 10.42.0.9'
  stop_stub
  environment "$DENIED" '' 2001:db8::1
  run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  stop_stub
  environment "$DENIED" 2001:db8::1 203.0.113.66
  run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  assert_output --partial 'a client can choose its address'
}

@test "a missing record, an open route and an answer of somebody else are no pass" {
  environment '[{"status":401,"headers":{"x-request-id":"other"}}]' 2001:db8::1 2001:db8::1
  run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  assert_output --partial 'no access record'
  stop_stub
  environment '[{"status":200,"headers":{"x-request-id":"one"}}]' 2001:db8::1 2001:db8::1
  run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  stop_stub
  environment '[{"status":403}]' 2001:db8::1 2001:db8::1
  run scripts/verify/client-address.sh /v1/items
  assert_failure 1
  assert_output --partial 'not from the gateway'
}

@test "a bad setting is an error before any request" {
  environment "$DENIED" 2001:db8::1 2001:db8::1
  run scripts/verify/client-address.sh 'v1/items?x'
  assert_failure 2
  VERIFY_LOGS_URL='' run scripts/verify/client-address.sh /v1/items
  assert_failure 2
  run cat "$stub_log"
  assert_output ''
}
