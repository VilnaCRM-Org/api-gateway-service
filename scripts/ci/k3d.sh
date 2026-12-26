#!/usr/bin/env bash
# A disposable k3d cluster with the real chart, the real image and the platform's own charts (Epic 16; docs/k3d.md).
#
# Usage: scripts/ci/k3d.sh <up|install|token|down>
#   up                  create the cluster, install Argo Rollouts, the edge and the tenancy of bootstrap-infrastructure,
#                       and the stand-ins of tests/k3d/dependencies.yaml
#   install [helm args] push the image, then apply the chart in the order of its waves, as Argo CD does: the accounts,
#                       each Job, and everything else. A failed Job stops it before any workload changes
#   token <subject> [<seconds>]   print a token signed by the key of the cluster; a UUID is a user,
#                       any other subject a service
#   down                delete the cluster and its registry
#
# Environment:
#   PLATFORM_DIR    a checkout of bootstrap-infrastructure (required by `up`); its `platform/` is used unchanged
#   APP_IMAGE       the production image to install (default api-gateway-service-app:prod)
#   K3D_STATE_DIR   kubeconfig, keys and passwords of the cluster (default target/k3d, which git ignores)
#   K3D_REGISTRIES  a registries.yaml to use instead of the generated one (a network that needs a pull-through cache)
#   K3D_ARGS        more arguments for `k3d cluster create`
#   HELM            the helm to use (default helm)
# Needs docker, k3d, kubectl, helm, openssl, jq and python3 with PyYAML. Every password and key is generated here and
# lives only in K3D_STATE_DIR and in the cluster.
# Exit status: 0; 1 a step failed; 2 usage or tool error.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
state="${K3D_STATE_DIR:-$root/target/k3d}"
name=gateway-e2e
registry="${name}-registry"
registry_port=5112
image="${APP_IMAGE:-api-gateway-service-app:prod}"
repository=vilnacrm-org/api-gateway-service
namespace=api-gateway-test
secrets=api-gateway-secrets
helm="${HELM:-helm}"
export KUBECONFIG="$state/kubeconfig"

usage() { sed -n '4,12s/^# \{0,1\}//p' "$0" >&2; exit 2; }
say() { printf '%s k3d.sh: %s\n' "$(date +%T)" "$*"; }
fail() { echo "k3d.sh: $1" >&2; exit "${2:-1}"; }
need() { local tool; for tool in "$@"; do command -v "$tool" >/dev/null || fail "$tool is required" 2; done; }
# The manifests are applied by the server, because the CRDs do not fit in the annotation of a client-side apply.
apply() { kubectl apply --server-side --force-conflicts --filename "${1:--}" >/dev/null; }
password() { openssl rand -hex 16 | tee "$state/$1"; }
secret() { local ns="$1" secret="$2"; shift 2; kubectl -n "$ns" create secret generic "$secret" "$@" --dry-run=client -o yaml | apply; }
config() { local ns="$1" map="$2"; shift 2; kubectl -n "$ns" create configmap "$map" "$@" --dry-run=client -o yaml | apply; }

# certificate <file name> <DNS name>: a leaf of the test CA.
certificate() {
  openssl req -new -newkey rsa:2048 -nodes -keyout "$state/$1.key" -subj "/CN=$1" -out "$state/$1.csr" 2>/dev/null
  openssl x509 -req -in "$state/$1.csr" -CA "$state/ca.crt" -CAkey "$state/ca.key" -days 2 -out "$state/$1.crt" \
    -extfile <(printf 'subjectAltName=DNS:%s\nextendedKeyUsage=serverAuth\n' "$2") 2>/dev/null
}

create_cluster() {
  k3d registry create "$registry" --port "127.0.0.1:${registry_port}" >/dev/null
  local registries="${K3D_REGISTRIES:-$state/registries.yaml}"
  # The image keeps its published name, which the chart requires; the node asks the local registry first.
  [ -n "${K3D_REGISTRIES:-}" ] ||
    printf 'mirrors:\n  ghcr.io:\n    endpoint: ["http://k3d-%s:5000"]\n' "$registry" >"$registries"
  # shellcheck disable=SC2086 # K3D_ARGS is a list of arguments
  k3d cluster create "$name" --image rancher/k3s:v1.34.13-k3s1@sha256:fb940fd33b04fe6894e5c09ca1d976e25a5eb378e2ee49144401d660dd1d306f --no-lb --timeout 120s \
    --registry-use "k3d-${registry}:${registry_port}" --registry-config "$registries" \
    --k3s-arg '--disable=traefik,metrics-server,servicelb@server:0' --kubeconfig-update-default=false ${K3D_ARGS:-} >/dev/null
  (umask 077; k3d kubeconfig get "$name" >"$KUBECONFIG")
}

platform() {
  local charts="$PLATFORM_DIR/platform" file
  local space
  for space in "$secrets" edge cloudflared databases kafka-test valkey-test observability logs argo-rollouts stub-test; do
    kubectl create namespace "$space" --dry-run=client -o yaml
    echo ---
  done | apply
  kubectl label namespace stub-test vilna.io/tier=service vilna.io/env=test >/dev/null
  printf 'apiVersion: scheduling.k8s.io/v1\nkind: PriorityClass\nmetadata: {name: vilna-test}\nvalue: 0\n' | apply
  # `databases` has one name in both environments, which the tenancy of `main` does not know yet.
  "$helm" template tenancy "$charts/tenancy" --values "$root/tests/k3d/tenant.yaml" --set classes.databases.shared=true >"$state/tenancy.yaml"
  python3 - "$state/tenancy.yaml" "$namespace" <<'PY' | apply
import sys
import yaml
with open(sys.argv[1], encoding="utf-8") as rendered:
    documents = [d for d in yaml.safe_load_all(rendered) if d]
meta = lambda d: d["metadata"]
print(yaml.safe_dump_all(d for d in documents if sys.argv[2] in (meta(d).get("namespace"), meta(d)["name"])))
PY
  "$helm" template argo-rollouts "$charts/addons/argo-rollouts" --namespace argo-rollouts --include-crds \
    --values "$charts/addons/argo-rollouts/values-local.yaml" --set "serviceNamespace=$namespace" \
    --set "argo-rollouts.controller.extraArgs={--namespaced,--namespace=$namespace}" >"$state/rollouts.yaml"
  "$helm" template edge "$charts/addons/edge" --namespace edge --include-crds \
    --values "$root/tests/k3d/edge.yaml" >"$state/edge.yaml"
  # The CRDs first: the other objects of the same file need them.
  for file in rollouts edge; do
    python3 - "$state/$file.yaml" <<'PY'
import sys
import yaml
path = sys.argv[1]
with open(path, encoding="utf-8") as rendered:
    documents = [d for d in yaml.safe_load_all(rendered) if d]
for suffix, crds in ((".crds", True), (".rest", False)):
    with open(path + suffix, "w", encoding="utf-8") as out:
        yaml.safe_dump_all([d for d in documents if (d["kind"] == "CustomResourceDefinition") is crds], out)
PY
    apply "$state/$file.yaml.crds"
  done
  kubectl wait --for=condition=Established crd --all --timeout=60s >/dev/null
  apply "$state/rollouts.yaml.rest"
  apply "$state/edge.yaml.rest"
  apply "$root/tests/k3d/platform-requests.yaml"
}

# The users, ACLs and topics of the values of the chart, as commands of the Kafka tools.
kafka_commands() {
  python3 - "$root/deploy/chart/values.yaml" "$root/deploy/chart/values-test.yaml" "$state" <<'PY'
import pathlib
import shlex
import sys
import yaml
base, test = (yaml.safe_load(pathlib.Path(path).read_text(encoding="utf-8"))["kafka"] for path in sys.argv[1:3])
state = pathlib.Path(sys.argv[3])
bin_, server = "/opt/kafka/bin/", "--bootstrap-server 127.0.0.1:9092"
print("set -eu\nexport KAFKA_HEAP_OPTS=-Xmx128m")
topics = {name: {**topic, **{k: v for k, v in test["topics"].get(name, {}).items() if k != "config"},
                 "config": {**topic["config"], **test["topics"].get(name, {}).get("config", {})}}
          for name, topic in base["topics"].items()}
# The User service owns this topic; iam-control only reads it.
topics["user.events.v1"] = {"partitions": 1, "replicas": 1, "config": {}}
for name, topic in topics.items():
    settings = " ".join(f"--config {shlex.quote(f'{k}={v}')}" for k, v in topic["config"].items())
    print(f"{bin_}kafka-topics.sh {server} --create --if-not-exists --topic {name} --partitions {topic['partitions']} "
          f"--replication-factor {topic['replicas']} {settings} >/dev/null")
flags = {"topic": "--topic", "group": "--group", "transactionalId": "--transactional-id"}
for user, settings in {**base["users"], **test.get("users", {})}.items():
    secret = (state / f"kafka-{user}").read_text(encoding="utf-8").strip()
    print(f"{bin_}kafka-configs.sh {server} --alter --entity-type users --entity-name {user} "
          f"--add-config 'SCRAM-SHA-512=[password={secret}]' >/dev/null")
    for quota, key in (("consumerByteRate", "consumer_byte_rate"),):
        if quota in settings.get("quotas", {}):
            print(f"{bin_}kafka-configs.sh {server} --alter --entity-type users --entity-name {user} "
                  f"--add-config {key}={settings['quotas'][quota]} >/dev/null")
    for acl in settings["acls"]:
        target = "--cluster" if acl["type"] == "cluster" else f"{flags[acl['type']]} {acl['name']}"
        operations = " ".join(f"--operation {operation}" for operation in acl["operations"])
        print(f"{bin_}kafka-acls.sh {server} --add --allow-principal User:{user} {operations} {target} >/dev/null")
PY
}

dependencies() {
  local user url
  openssl req -x509 -newkey rsa:2048 -nodes -keyout "$state/ca.key" -out "$state/ca.crt" -days 2 -subj '/CN=k3d test CA' \
    -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign' 2>/dev/null
  certificate postgres pg-rw.databases.svc
  certificate kafka kafka.kafka-test.svc
  certificate valkey valkey-0.valkey-test.svc.cluster.local
  openssl genrsa -out "$state/jwt.key" 2048 2>/dev/null
  openssl rsa -in "$state/jwt.key" -pubout -out "$state/jwt-public-keys.pem" 2>/dev/null

  secret databases roles --from-literal=admin="$(password db-admin)" --from-literal=owner="$(password db-owner)" \
    --from-literal=runtime="$(password db-runtime)"
  secret databases tls --from-file=tls.crt="$state/postgres.crt" --from-file=tls.key="$state/postgres.key"
  config databases database-roles --from-file="$root/deploy/database/roles.sh"
  secret kafka-test tls --from-file=keystore.pem=<(cat "$state/kafka.key" "$state/kafka.crt" "$state/ca.crt")
  printf 'user default off\nuser api-gateway-service on >%s ~rl:* resetchannels +@all -@dangerous -@admin\n' "$(password valkey)" >"$state/users.acl"
  secret valkey-test tls --from-file=tls.crt="$state/valkey.crt" --from-file=tls.key="$state/valkey.key" \
    --from-file=ca.crt="$state/ca.crt" --from-file=users.acl="$state/users.acl"
  config stub-test verify-stub --from-file="$root/scripts/ci/gateway-load-stub.py"

  # What the pods read through the Kubernetes API (docs/service-release.md).
  password kafka-iam-state-drill >/dev/null
  for user in iam-control iam-gateway iam-gateway-bootstrap iam-control-probe; do
    secret "$secrets" "$user" --from-literal=password="$(password "kafka-$user")"
  done
  secret "$secrets" iam-control-database --from-literal=password="$(cat "$state/db-runtime")"
  secret "$secrets" iam-migrate-database --from-literal=password="$(cat "$state/db-owner")"
  url="rediss://api-gateway-service:$(cat "$state/valkey")@valkey-0.valkey-test.svc.cluster.local:6379/0"
  secret "$secrets" iam-valkey --from-literal=url="$url"
  secret "$secrets" iam-control-access-log --from-literal=cursor-key="$(password cursor-key)$(openssl rand -hex 16)"
  local ca
  for ca in kafka-ca valkey-ca iam-database-ca; do config "$namespace" "$ca" --from-file="$state/ca.crt"; done

  config logs vector --from-file=collect.yaml="$root/tests/k3d/collector.yaml"
  apply "$root/tests/k3d/dependencies.yaml"
  say 'waiting for the stand-ins'
  local space
  for space in cloudflared databases kafka-test valkey-test logs stub-test edge argo-rollouts; do
    kubectl -n "$space" wait --for=condition=Available deployment --all --timeout=240s >/dev/null &
  done
  local job
  for job in $(jobs -p); do wait "$job" || fail 'a stand-in did not start'; done
  kafka_commands | kubectl -n kafka-test exec --stdin deployment/kafka -- sh || fail 'the Kafka users, ACLs and topics'
}

up() {
  need docker k3d kubectl "$helm" openssl jq python3
  [ -d "${PLATFORM_DIR:-}/platform/tenancy" ] || fail 'PLATFORM_DIR names no checkout of bootstrap-infrastructure' 2
  mkdir -p "$state"
  chmod 700 "$state"
  say 'cluster'
  create_cluster
  say 'platform charts'
  platform
  say 'dependencies'
  dependencies
  say 'ready'
}

# Render the chart to $state/chart.yaml with the values of a platform-local installation. The library comes from GHCR.
render() {
  local chart="$state/chart" digest
  # The templates of now with the library that was fetched for the same lock file.
  mkdir -p "$chart"
  if cmp -s "$root/deploy/chart/Chart.lock" "$chart/Chart.lock"; then
    find "$chart" -mindepth 1 -maxdepth 1 ! -name charts -exec rm -rf {} +
  else
    rm -rf "$chart"
  fi
  mkdir -p "$chart"
  cp -R "$root/deploy/chart/." "$chart"
  [ -d "$chart/charts" ] || "$helm" dependency build "$chart" >/dev/null
  docker tag "$image" "localhost:${registry_port}/${repository}:e2e"
  digest="$(docker push "localhost:${registry_port}/${repository}:e2e" | sed -n 's/.*digest: \(sha256:[0-9a-f]*\).*/\1/p')"
  [ -n "$digest" ] || fail 'the registry returned no digest'
  "$helm" template api-gateway "$chart" --namespace "$namespace" --values "$chart/values-test.yaml" \
    --values "$chart/values-local.yaml" --set "vilna-service.image.digest=$digest" \
    --set-file "jwt.publicKeys=$state/jwt-public-keys.pem" "$@" >"$state/chart.yaml"
}

# hook <job>: replaces the Job, as the hook policy BeforeHookCreation does, and waits for its end.
hook() {
  local job="$1" result=""
  python3 - "$state/chart.yaml" "$job" >"$state/$job.yaml" <<'PY'
import sys
import yaml
with open(sys.argv[1], encoding="utf-8") as rendered:
    print(yaml.safe_dump_all(d for d in yaml.safe_load_all(rendered) if d and d["kind"] == "Job" and d["metadata"]["name"] == sys.argv[2]))
PY
  grep -q '^kind: Job' "$state/$job.yaml" || return 0
  kubectl -n "$namespace" delete job "$job" --ignore-not-found --wait >/dev/null
  apply "$state/$job.yaml"
  local deadline=$((SECONDS + 300))
  while [ "$SECONDS" -lt "$deadline" ]; do
    result="$(kubectl -n "$namespace" get job "$job" --output json |
      jq -r '[.status.conditions[]? | select(.status == "True" and (.type | IN("Complete", "Failed"))) | .type][0] // empty')"
    [ -z "$result" ] || break
    sleep 1
  done
  kubectl -n "$namespace" logs "job/$job" --tail=20 || true
  [ "$result" = Complete ] || fail "the hook $job ended with '${result:-no result}'; no workload was changed"
}

# wave <early|rest>: applies the objects of wave -3, which the Jobs need, or all the others but the Jobs.
wave() {
  python3 - "$state/chart.yaml" "$1" <<'PY' | apply
import sys
import yaml
early = lambda d: "argocd.argoproj.io/sync-wave" in d["metadata"].get("annotations", {})
with open(sys.argv[1], encoding="utf-8") as rendered:
    documents = [d for d in yaml.safe_load_all(rendered) if d and d["kind"] != "Job"]
print(yaml.safe_dump_all(d for d in documents if early(d) is (sys.argv[2] == "early")))
PY
}

install() {
  need docker kubectl "$helm" jq python3
  render "$@"
  wave early
  hook iam-migrate
  # In a cluster an operator does this once, after the first migration (docs/operations.md, "Database roles").
  # shellcheck disable=SC2016 # the shell of the pod expands it
  kubectl -n databases exec --stdin deployment/postgres -- sh -c \
    'PGPASSWORD="$OWNER_PASSWORD" psql --no-psqlrc --quiet --set ON_ERROR_STOP=1 --host 127.0.0.1 --username iam_owner --dbname gateway' \
    <"$root/deploy/database/runtime-grants.sql" || fail 'the rights of the runtime login'
  hook iam-bootstrap
  wave rest
  local rollout generation
  for rollout in iam-control iam-gateway; do
    # The phase is that of the old specification until the controller has seen the new one.
    generation="$(kubectl -n "$namespace" get rollout "$rollout" --output jsonpath='{.metadata.generation}')"
    kubectl -n "$namespace" wait --for=jsonpath='{.status.observedGeneration}'="$generation" "rollout/$rollout" --timeout=60s >/dev/null ||
      fail "Argo Rollouts did not see the new $rollout"
    kubectl -n "$namespace" wait --for=jsonpath='{.status.phase}'=Healthy "rollout/$rollout" --timeout=240s >/dev/null || {
      kubectl -n "$namespace" get pods,events >&2
      fail "$rollout is not healthy"
    }
  done
  say 'installed'
}

token() {
  local now header payload role=ROLE_SERVICE
  [[ "$1" =~ ^[0-9a-f]{8}-[0-9a-f-]{27}$ ]] && role=ROLE_USER
  base64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }
  now="$(date +%s)"
  header="$(printf '{"alg":"RS256","typ":"JWT"}' | base64url)"
  payload="$(printf '{"iss":"vilnacrm-user-service","aud":["vilnacrm-api","vilnacrm-iam"],"sub":"%s","sid":"%s-session","jti":"%s-%s","roles":["%s"],"iat":%s,"nbf":%s,"exp":%s}' \
    "$1" "$1" "$1" "$(openssl rand -hex 6)" "$role" "$now" "$now" "$((now + ${2:-900}))" | base64url)"
  printf '%s.%s.%s' "$header" "$payload" "$(printf '%s.%s' "$header" "$payload" | openssl dgst -sha256 -sign "$state/jwt.key" | base64url)"
}

command="${1:-}"
[ $# -gt 0 ] && shift
case "$command" in
  up) up ;;
  install) install "$@" ;;
  token) [ $# -ge 1 ] || usage; token "$@" ;;
  down)
    k3d cluster delete "$name" >/dev/null 2>&1 || true
    k3d registry delete "k3d-${registry}" >/dev/null 2>&1 || true
    rm -rf "$state" ;;
  *) usage ;;
esac
