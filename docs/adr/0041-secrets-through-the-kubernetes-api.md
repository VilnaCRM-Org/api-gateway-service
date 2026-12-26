# 0041. Secrets through the Kubernetes API

Status: accepted by the owner on 2026-12-26 as option 1 of the platform's document on the start of the backends.

Planning decisions: epic 16 of `specs/29-k8s-migration/epics.md`. It settles the question that [ADR 0040](0040-plain-http-behind-the-platform-edge.md) left open: where the Secrets of the gateway live.

## Context

Traefik reads every Secret of a namespace that has a route, and loads no route without that right. The namespace of the gateway has one, and the gateway needs eight Secrets with passwords for its database, Kafka and Valkey and with the key of its cursors. An admission rule of the platform therefore refuses every Secret there. A pod can mount a Secret, or take a variable from it, only in its own namespace.

## Decision

- The Secrets live in the namespace `api-gateway-secrets`, which has no route and no pod. The platform makes them and one Role for each account. A Role grants `get` on the named Secrets of that account and nothing else: no `list`, no `watch`, no other Secret.
- `KUBERNETES_SECRETS` lists what a command takes from there, for example `DATABASE_PASSWORD=iam-control-database/password`, and `KUBERNETES_SECRETS_NAMESPACE` names the namespace. `serve`, `gateway`, `migrate` and `iam-bootstrap` read the values once, at their start and before they validate their configuration. Only seven settings can come from a Secret; every other name is refused, and so is a setting that is set as a variable too.
- The pod authenticates with its own mounted token over TLS with the authority of the cluster.
- A pod asks for half a minute before it gives up, because its network way or its rights can arrive a few seconds after it. Then it exits with status 2 and names the Secret and the key, never a value.
- `DATABASE_PASSWORD` is a setting of its own. The service puts it into `DATABASE_URL` percent-encoded, so a password may hold any character.
- `migrate` and `iam-bootstrap` have a ServiceAccount each. They were PreSync hooks and are Sync hooks now, because their accounts and the ConfigMap with the public keys must exist before them. Waves keep the order: accounts and ConfigMap, `iam-migrate`, `iam-bootstrap`, then both workloads. A failed Job still stops the sync before a workload changes.
- The public keys of the tokens are no secret. They are a value of the chart, `jwt.publicKeys`, in the ConfigMap `iam-jwt-public-keys`.
- Without `KUBERNETES_SECRETS` nothing changes: compose and every other deployment set the variables themselves.

## Consequences

- Whoever takes over the edge reads no password of the gateway.
- Whoever takes over a pod of the gateway reads its three Secrets, as before with variables. The values are no longer in the environment of the process or in the Pod object.
- A new password needs a restart of the pods. That was so with variables too.
- While the API server is down, no new pod starts. A pod that runs is not affected.
- The first start waits for the platform: without the Role a pod restarts every half minute and says which Secret it cannot read.
- `check-config` checks the list and contacts nothing. It cannot tell whether a Secret exists.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| A proxy without secrets in the namespace with the route | rejected by the owner | one more part on the way of every request |
| Let the edge read the Secrets | rejected by the owner | the part next to the internet would hold every password |
| An init container that writes the values to a shared volume | rejected | a second program with the same rights, and the values in a file |
