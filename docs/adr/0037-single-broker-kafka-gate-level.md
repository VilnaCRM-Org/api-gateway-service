# 0037. A Kafka gate level for a platform with one broker

Status: proposed. It is implemented; an owner accepts it with the pull request that adds it.

Planning decisions: Story 16.1 of `specs/29-k8s-migration/epics.md` and requirement FR-72 of the `prd.md` of `specs/8-iam-scaffolding-and-spikes/`. It amends [ADR 0029](0029-kafka-on-strimzi-and-the-configuration-gates.md). The planning bundle calls this record 0035.

## Context

The gates compare the state topic with the settings that the design needs, among them replication factor 3 and two in-sync replicas. The test cluster has one node and one broker, so that topic cannot exist there. The only other level, `relaxed`, also skips the check of who may write the topic, and it is refused outside `dev` and `test`. Test would then run without the rules that protect prod.

## Decision

`KAFKA_CONFIG_GATES` gets a third level, `single-broker`:

| Rule | `enforce` | `single-broker` | `relaxed` |
| --- | --- | --- | --- |
| Replication factor | 3 | exactly 1 | any |
| `min.insync.replicas` | 2 | exactly 1 | at least 1 |
| Compaction, one partition, append time, no unclean election | checked | checked | checked |
| Only `iam-control` writes, no access without an ACL | checked | checked | skipped with a warning |
| Where it is accepted | everywhere | everywhere | `APP_ENV` `dev` or `test` |

`enforce` stays the default. A cluster with three brokers never uses `single-broker`: the level demands exactly one replica, so a well-replicated topic fails it.

## Consequences

- Test checks the same access rules as prod, so a wrong ACL is found before prod.
- With one replica an acknowledged write is lost when the disk of the broker is lost. PostgreSQL stays the source of truth and a resync rebuilds the topic, which the quarterly drill rehearses.
- The epoch check of the freshness contract ([ADR 0024](0024-freshness-contract.md)) has one replica to ask, so test says nothing about a failover. That remains a prod drill.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| `relaxed` in test | rejected | it drops the access checks, which are what test should prove |
| Two settings for the two numbers | rejected | every pair of numbers would be valid, including a wrong one in prod |
| Three brokers on the one node | rejected | three processes on one disk cost memory and protect nothing |
