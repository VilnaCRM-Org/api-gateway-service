# 0029. Kafka on Strimzi and the configuration gates

Status: accepted.

Amendments proposed: [ADR 0035](0035-one-zone-sizing-behind-the-shared-edge.md) (the platform of the VilnaCRM clusters) and [ADR 0037](0037-single-broker-kafka-gate-level.md) (the gate level `single-broker`).

Planning decisions: sections 9.1, 17.11 and 17.12 of `specs/8-iam-scaffolding-and-spikes/architecture.md` and requirements FR-53, FR-72, FR-88 and NFR-25 of its `prd.md`. Story 15.4 ships the platform resources; this record is added with it.

## Context

The gateway refuses to become ready unless the state topic has exactly the configuration the design relies on (FR-72), and `iam-control` refuses to publish unless the topic ACLs and the broker authorizer are as designed. The gates only detect drift: something has to put the cluster into the gated configuration in the first place, and that something must be reviewed like code. A topic created by the service, or by `auto.create.topics.enable`, would take broker defaults (a different cleanup policy, several partitions, no minimum in-sync replicas) and fail the gates at the worst moment.

## Decision

- Kafka runs on Strimzi in KRaft mode, on Kafka 4.0.0 with `metadataVersion` 4.0-IV3. The required operator version is Strimzi 0.47.0, which supports Kafka 4.0.x; an older operator leaves the `Kafka` resource not ready. The KIP-848 consumer group protocol that the User service consumer joins with is generally available in Kafka 4.0 and enabled by default, so the manifest sets no `group.coordinator.rebalance.protocols` key (on Kafka 3.9 it was an early-access preview that needed the key). Three brokers, one per zone with rack awareness on `topology.kubernetes.io/zone`, and three controllers in a separate node pool. The broker defaults are replication factor 3, `min.insync.replicas` 2, unclean leader election off and automatic topic creation off. The TLS listener authenticates with `scram-sha-512`, and `authorization.type: simple` runs with `allow.everyone.if.no.acl.found: false`, so a principal without an ACL can do nothing.
- Topics are `KafkaTopic` resources that the Topic Operator reconciles. `iam.policy.state.v1` has one partition, three replicas and each setting of section 9.1 of the architecture; `iam.events.v1` is a delete-policy topic with seven days of retention. The service never creates a topic.
- Principals are `KafkaUser` resources. Only `iam-control` writes the IAM topics; it also reads the state topic by `assign` without a group ACL and may `DescribeConfigs` on the cluster for the authorizer check. Both gateway principals read and describe the state topic and nothing else. Strimzi quotas apply per user, so the bootstrap read has its own principal, `iam-gateway-bootstrap`, the only one with a `consumerByteRate` quota.
- Valkey is one primary and two replicas with Sentinel, one pod per zone, behind a NetworkPolicy that admits the gateway pods only. The gateway reaches it over TLS: `RATE_LIMIT_STORE_URL` accepts `rediss://` and `rediss+sentinel://` (the `redis` crate with its rustls feature) and `RATE_LIMIT_STORE_CA_FILE` names the CA that signed the server certificate, so the password and the rate-limit traffic no longer cross namespaces in cleartext. The server side is the Secret `valkey-tls` mounted into the server and Sentinel containers, `tls-port` 6380 and 26380, and `tls-replication yes`, `tls-auth-clients no` (clients authenticate with the password, the certificate only protects the channel), documented in `docs/operations.md`. Loki keeps the `access` lane 90 days and the `audit` lane 400 days with structured metadata enabled (NFR-25). A Grafana Alloy DaemonSet parses the gateway's JSON lines and sets the five fixed labels `app`, `env`, `lane`, `decision` and `upstream`, and drops every other label.
- The resources were plain, already-rendered YAML, deleted on 2026-12-27 because the platform of the VilnaCRM clusters creates its own (Git history, commit `d17feea`). Whatever the platform runs must keep the invariants that the configuration gates of FR-72 check at runtime. The chart declares the topics, users and rights that it expects ([helm-chart.md](../helm-chart.md)).
- The raised `containerLogMaxSize` on the gateway node pool is a kubelet setting and is documented in `docs/operations.md`, not expressed as a manifest.

## Consequences

- Until 2026-12-27 a Bats suite failed on a change to a broker default, a topic setting, an ACL, a quota, a retention period or a label of the pipeline. The tests of the chart refuse a replica setting of a topic, because the brokers decide on it, any right for `iam-control-probe` and a user besides the four of the service; they do not compare the quota or the other topic settings. That the login of the gateway cannot write the policy state is a cluster test (`tests/k3d/security.bats`). No test of this repository covers the broker defaults, the log retention and the labels of the collector: the platform owns them, and only the configuration gates find a drift of the gated Kafka settings.
- The compose broker has an authorizer, and the integration tests check with it that the gate finds a foreign write right. Only the cluster tests of `tests/k3d/` run with the users and rights of the chart.
- The quota figure and the storage sizes are estimates until Story 16.7 measures them.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Create the topics from the service at startup | rejected | the service would need cluster-level rights, and a race with the Topic Operator could leave broker defaults in place |
| One gateway principal for the tail and the bootstrap | rejected | a per-user quota would throttle the tail fetches that prove freshness |
| Amazon MSK instead of Strimzi | rejected | the ACL and authorizer checks of FR-72 are written against the Strimzi `Kafka` configuration, and Strimzi keeps the topics as reviewed resources |
| A label for every id in the access log | rejected | one label value per subject or request would explode the Loki index; ids stay in the line or in structured metadata |
