# 0040. Plain HTTP behind the platform edge

Status: proposed. The owner of the platform edge accepts it together with the port of the edge.

Planning decisions: Stories 16.3 and 16.5 of `specs/29-k8s-migration/epics.md`. It amends [ADR 0028](0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md) for the VilnaCRM clusters.

## Context

ADR 0028 ends TLS in the gateway pod, because on EKS a load balancer in the cloud sends the traffic over a network that others share. On the VilnaCRM clusters the traffic comes through a Cloudflare tunnel to the shared Traefik edge. The edge sends plain HTTP to port 8080 of every service and has no trust for a TLS backend. The gateway refused to start without a certificate pair when `APP_ENV` is `prod`, so edge and gateway could not talk to each other.

A TLS key in the pod has a cost of its own there: the edge can read every Secret of a namespace with a route.

## Decision

- `GATEWAY_PLAIN_HTTP=true` lets the public and the east-west listener serve plain HTTP in every environment. The default stays `false`, and without it a missing certificate pair stops the gateway in `prod` as before. The setting is refused together with a certificate or key file, so a pair is never ignored in silence.
- The chart sets it, listens on 8080 and mounts no certificate. The network policy of the platform decides who reaches the port.
- Everything else that ADR 0028 and [ADR 0022](0022-security-controls-of-iam-and-the-gateway-edge.md) require of a request stays. A request of the edge names no scheme, so the cross-site rule compares its origin with `https://` and the host, which is what the browser sent.

## Consequences

- Bearer tokens and session cookies cross the pod network in clear text. Traffic between nodes is inside the WireGuard mesh of the platform. On one node, whoever has root there can read it, and could read the key of the pod too.
- The pod needs one Secret less, and no certificate can expire in it. The alert on a failed certificate reload stays in the chart and is quiet while the pod has no certificate.
- A deployment without such an edge keeps TLS in the pod: `docker-compose.prod.yml` and `deploy/kubernetes/` do not set the variable.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| TLS between edge and pod | rejected | the edge needs a trusted authority for one service, and the pod a private key that the edge can read |
| `APP_ENV=test` in the clusters | rejected | it also switches off the Kafka, Loki and database session checks |
| Plain HTTP whenever no pair is set | rejected | a forgotten Secret would then silently remove TLS from other deployments |
