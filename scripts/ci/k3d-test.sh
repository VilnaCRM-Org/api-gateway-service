#!/usr/bin/env bash
# Run the cluster tests of tests/k3d (docs/k3d.md) against the cluster of `scripts/ci/k3d.sh`.
#
# Usage: scripts/ci/k3d-test.sh [<suite>...]
# A suite is the name of a file in tests/k3d without `.bats`. Without one every suite runs but `drill`, which takes a
# quarter of an hour. The order matters: `restart` puts the most load on the cluster, so it is the last.
# Exit status: 0; 1 a test failed; 2 usage error.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
[ $# -gt 0 ] || set -- install security routes verify tls restart
files=()
for suite in "$@"; do
  [ -f "tests/k3d/${suite}.bats" ] || { echo "k3d-test.sh: no suite ${suite}" >&2; exit 2; }
  files+=("tests/k3d/${suite}.bats")
done
bats=bats
[ ! -x .tools/bats/core/bin/bats ] || bats=.tools/bats/core/bin/bats
export BATS_LIB_PATH="$root/.tools/bats/lib:/opt/bats/lib:/usr/lib/bats"
exec "$bats" --timing "${files[@]}"
