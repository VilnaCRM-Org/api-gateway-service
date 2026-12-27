# 0042. Test traffic in the gateway

Status: proposed. Accepted when the owner of the platform has accepted how the gateway tells a synthetic tenant.

Planning decisions: stories S37.5, S37.8 and S37.17 of the platform (issues 731 and 743 of bootstrap-infrastructure).

## Context

The platform tests a new version before a visitor reaches it. A request names the new version with a token in `x-vilna-shadow`. The QA agents mark their requests with a token in `x-vilna-synthetic`, and they may change data of a synthetic tenant only. At the edge a guard checks the tokens for the websites. On the host `api` the gateway has to do both.

The gateway decides by route, account and permission. It knows no tenant of a record, and the services hold the mark "synthetic" in their own data.

## Decision

- `GATEWAY_TEST_TRAFFIC_FILE` names a JSON file with the SHA-256 digests of the accepted tokens and with the accounts of the synthetic tenant of each service. The chart writes it from `testTraffic`.
- The holders are fixed: `verify-shadow`, `qa-agents-shadow` and `qa-agents-synthetic`. Each has a value `current` and, during a rotation, `previous`.
- The tokens are judged before anything else. A token that is wrong, of the other class or given twice is 403. An empty header counts as none.
- An accepted shadow token sends the request to the Service `<name>-canary` in the namespace of the upstream. The gateway watches these Services only when the file is set. Without such a Service the answer is 502, and never one of the old version.
- A request with a token of the QA agents, in either header, may write only with an account that the file lists for the service of the route. Otherwise it is 403 with a log line, and the service never sees it.
- Everything but `GET`, `HEAD` and `OPTIONS` is a write, a GraphQL query over `POST` included, and so is every upgrade. A write without an account and a write to IAM itself are always refused.
- Every answer to a request with a token has `Cache-Control: no-store`. No header `x-vilna-*` passes the gateway, neither to a service nor to a client.
- The file is read again every 5 seconds, so a new token needs no restart. A missing or broken file accepts no token.

## Consequences

- The digest of 256 random bits tells nothing about the token, so the file is a ConfigMap and the gateway gets no new Secret. The token itself in place of its digest would be a leak; nothing can tell the two apart.
- A rotation has to write the digest here too. Until then the edge accepts a new token and the gateway refuses it.
- The account stands for the tenant. An account in the list must belong to the synthetic tenant and to no other, because the gateway would let it write to every tenant that it may reach.
- With a QA token nobody can sign in through an anonymous route. The agents sign in without the token.
- A GraphQL socket takes no test token, and a federated operation that needs the router cannot reach a new version. Both are refused.
- Visitors are not affected when the file is broken.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| The tokens in a Secret, read as in ADR 0041 | rejected | read once at the start, so each rotation needs a restart, and the gateway would hold values that it does not need |
| Ask the service whether the tenant is synthetic | rejected | the service must never see the request, and no service has such an address |
| Take the tenant from the path or a header | rejected | the paths have none, and a header comes from the caller |
| Send a shadow request to the old version when there is no new one | rejected | the test of a release would pass without testing it |
