#!/usr/bin/env bash
# Install helm, k3d and kubectl for scripts/ci/k3d.sh, each at the version and checksum of platform/versions.yaml of
# bootstrap-infrastructure. For linux/amd64, as the hosted runners are.
#
# Usage: scripts/ci/install-k3d-tools.sh <directory>
# Exit status: 0; 1 a download failed or has another checksum; 2 usage error.
set -euo pipefail

HELM_VERSION=3.22.1
HELM_SHA256=896cf63684a42a723d61c980369d6e588330927deb13676ca0d85006dd6da0ea
K3D_VERSION=5.9.0
K3D_SHA256=06d8f25bc3a971c4eb29e0ff08429b180402db0f4dec838c9eac427e296800a0
KUBECTL_VERSION=1.34.13
KUBECTL_SHA256=b4bb494e9466a7a94bb851414548bc0d3e2f8da90757e6eccc3371e648648591

[ $# -eq 1 ] || { echo 'usage: scripts/ci/install-k3d-tools.sh <directory>' >&2; exit 2; }
mkdir -p "$1"
target="$(cd "$1" && pwd)"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

# fetch <file> <URL> <checksum>
fetch() {
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 --retry 3 --output "$workdir/$1" "$2"
  echo "$3  $workdir/$1" | sha256sum --check --strict --quiet -
}
fetch helm.tar.gz "https://get.helm.sh/helm-v${HELM_VERSION}-linux-amd64.tar.gz" "$HELM_SHA256"
fetch k3d "https://github.com/k3d-io/k3d/releases/download/v${K3D_VERSION}/k3d-linux-amd64" "$K3D_SHA256"
fetch kubectl "https://dl.k8s.io/release/v${KUBECTL_VERSION}/bin/linux/amd64/kubectl" "$KUBECTL_SHA256"
tar -xzf "$workdir/helm.tar.gz" -C "$workdir" --strip-components=1 linux-amd64/helm
install -m 0755 "$workdir/helm" "$workdir/k3d" "$workdir/kubectl" "$target/"
