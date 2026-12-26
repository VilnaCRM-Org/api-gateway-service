#!/usr/bin/env bash
# Runs k6 or Schemathesis, whichever this file is linked as, from the image that deploy/verify/verify.Dockerfile uses.
# It gets only the variables that the suites read, by name, so no value stands in the process list.
set -euo pipefail
tool="$(basename "$0")"
root="$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)"
image="$(sed -n -E "s#^FROM ([^ ]*/${tool}:[^ ]+) AS .*#\1#p" "$root/deploy/verify/verify.Dockerfile")"
[ -n "$image" ] || { echo "container-tool.sh: no image of ${tool}" >&2; exit 2; }
variables=()
for variable in API_HOST API_PORT GATEWAY_URL GATEWAY_ACCESS_TOKEN IAM_ADMIN_TOKEN IAM_NO_RIGHTS_TOKEN VERIFY_BASE_URL \
  VERIFY_HOST VERIFY_TOKEN VERIFY_STRANGER_TOKEN VERIFY_DECISION_URL VERIFY_DECISION_TOKEN VERIFY_IAM_URL; do
  variables+=(--env "$variable")
done
exec docker run --rm --interactive --network host --user "$(id -u)" --env HOME=/tmp "${variables[@]}" \
  --volume "$root:$root" --volume "${TMPDIR:-/tmp}:${TMPDIR:-/tmp}" --workdir "$PWD" "$image" "$@"
