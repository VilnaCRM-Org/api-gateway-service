# 0036. Kubernetes service-account tokens for automated callers of IAM

Status: proposed. Accepted when a platform owner has granted the review right and the network path below.

Planning decisions: Story 16.7 of `specs/29-k8s-migration/epics.md` and requirements FR-3 and FR-25 of the `prd.md` of `specs/8-iam-scaffolding-and-spikes/`. The planning bundle calls this record 0034.

## Context

Each service registers its own routes when it is deployed, and the state drill starts a resync. Both run as Kubernetes Jobs and need a credential for the management API. That API accepts tokens of the User service only, and a service token lives 15 minutes at most, so a Job would need a signing key or a long-lived secret. A Job already has an identity: the token that the cluster mounts for its service account, bound to the pod and to one audience.

## Decision

- `iam-control` accepts such a token when `SERVICE_ACCOUNT_AUDIENCE` and `SERVICE_ACCOUNT_ALLOWLIST` are both set. With both unset nothing changes, and one without the other fails at start-up.
- The API server decides whether a token is valid. IAM reads the issuer without trusting it, only to choose the path, and posts the token to `TokenReview`. It requires an authenticated answer for the configured audience, a user name on the allow-list and a token that is bound to a pod.
- Claims read before the review may refuse a token early. They never admit one.
- An account maps to one service principal, one to one, so an audit record names one account. The principal then needs a role like any other: the allow-list authenticates and grants nothing.
- `service iam-bootstrap --principal <name>=system:serviceaccount:<namespace>:<account> --role <name>=<role>` gives the principal its role. The roles are a closed set: `route-registrar` may read and replace route sets, for the service of its own name only; `policy-drill` may start a resync, follow it and read the policy status.
- A registrar writes only what `SERVICE_ACCOUNT_ROUTES` lists for it: hosts, path prefixes, browser origins, more origins for single operations without credentials, and the operations that may be anonymous. Its routes forward to its own declared upstream only, and it cannot take a rate policy off a route. It cannot create or change an upstream. `iam-bootstrap` declares that from the same list, with the namespace of the account, as a system entry. Without an entry a registrar can write nothing.
- An accepted review is remembered for at most 30 seconds. Revocations are checked on every request, so a cut-off takes effect at once.
- If the API server does not answer, the caller gets 503. The same now holds when the revocation state cannot be read, which was 500. It is never admitted, and the token appears in no answer and no log.

The caller mounts a projected token with the audience of `serviceAccounts.audience` in the chart, `api-gateway`, and a lifetime of 10 minutes.

What the platform must grant, because the admission rules refuse it in the chart of a service:

- a ClusterRole that allows only `create` on `tokenreviews.authentication.k8s.io`, bound to the service account of `iam-control`;
- network access from `iam-control` to the API server.

## Consequences

- A service cannot take a free path of another host, point its traffic elsewhere or open an operation, even when its pipeline or its pod is taken over. The price: a new path prefix, host or anonymous operation needs a change and a release here first.
- No secret is stored, rotated or copied for these callers, and a deleted pod's token stops working.
- Registering routes now depends on the API server. Serving traffic does not: the gateway never takes part.
- `iam-control` gains one read-only right on the cluster. A compromised process could ask whether a token is valid, and nothing else.
- Until the platform grants both, the documented fallback is a User service token in a sealed secret. It is off by default.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Verify the tokens offline with the cluster's public keys | rejected | a deleted pod or account would stay valid until the token expires, and the keys need their own rotation |
| A long-lived token in a sealed secret | fallback only | it must be rotated by hand and is valid wherever it leaks to |
| Mutual TLS with a client certificate per service | rejected | a second identity system beside the one that Jobs have already |
| Let a registrar take any free path and keep its own upstream | rejected on 2026-12-27 | the platform asks for a reviewed list, and `iam:route:anonymous` in the hands of a pipeline would open every route of the service |
| Let any account of the cluster in and rely on roles | rejected | the allow-list keeps an unexpected account out before any role is read |
