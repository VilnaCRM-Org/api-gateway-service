# 0025. Kafka scope and inbound User service events

Status: accepted.

Planning decisions: the Kafka scope of `specs/8-iam-scaffolding-and-spikes/architecture.md` (amended R5, owner decisions D1 and D14b), section 10.2 on the consumer of `user.events.v1`, and requirements FR-18 and NFR-19 of its `prd.md`. Story 13.5 implements the consumer.

## Context

The owner decided that every microservice talks over a message bus and that IAM reads the session and user events of the User service from it instead of being called. Kafka is that bus. IAM must therefore be exact about which topics it produces, which it consumes and where, so that the data plane stays free of a second ordering and a foreign wire format.

## Decision

1. **Kafka scope.** IAM produces two topics only: the state topic `iam.policy.state.v1` (`POLICY_TOPIC`) and the events topic `iam.events.v1` (`EVENTS_TOPIC`), both through the fenced relay of ADR 0017. IAM consumes its own state topic (gateway pods in tail mode, `iam-control` by assignment for anti-entropy, the shadow bootstrap and resync) and, in the control plane only, `user.events.v1` (`USER_EVENTS_TOPIC`), which the User service owns. Gateway pods never read `user.events.v1`, and Valkey holds rate-limit counters only.
2. **Why republish instead of letting pods read it.** The state topic is the version clock: one partition, gap-free versions and a digest per version. A second topic read by pods would share no order with it, so a pod could not prove that it applied every change acknowledged before `t - T_hard` across both. `iam-control` therefore applies each revocation to PostgreSQL, and the relay republishes it as a revocation record of the state topic.
3. **The consumer.** `UserEventConsumer` runs in every `iam-control` replica as a member of the consumer group `USER_EVENTS_CONSUMER_GROUP` (default `iam-control-user-events`) with the client id `iam-control-user-events-<POD_NAME>`, and starts only when `USER_EVENTS_TOPIC` is set. It speaks the KIP-848 group protocol with auto-commit off (ADR 0026, capability 8 passed, so the manual-assignment fallback is not used). Delivery is at least once and one user's events stay ordered because the topic is keyed by user id.
4. **Events applied.** `user.session.revoked` {userId, sessionId} records the session as revoked; `user.all_sessions_revoked` and `user.refresh_token_theft_detected` {userId} set the cut-off of the user to the time of the event plus `JWT_CLOCK_SKEW`, because User service pods' clocks may differ (a user who signs in again within that margin is refused once); `user.deleted` {userId} sets the same cut-off and revokes every assignment of the user. Every record takes the source `user-service` and the actor `system:user-service`. Each applied event commits one policy version with its revocation state records, an audit record and the event `iam.session.revoked`, `iam.user_tokens.cut_off` or `iam.user_role.revoked`.
5. **Idempotence.** The record of the consumed event in `iam_inbound_events` is written in the same transaction as the revocation, so a consumer stopped between the PostgreSQL commit and the commit of the position finds the event recorded when it is delivered again and changes nothing. The Kafka position is committed only after everything the poll returned was applied; a record that fails to apply stays at the head of the batch and is tried again, so it is never skipped.
6. **Skipped records.** A well-formed event of another type is recorded as `ignored`; a record that is neither envelope, or lacks a field its type needs, is recorded as `dead_letter`, counted in `user_events_dead_letters_total`, logged as an error for the alert and skipped, so one bad record never blocks the partition. A revocation that the handler refuses for good is a dead letter too, with the same metric and a log line `a user event was refused and was skipped`: an invalid value, a refusal of the domain, or a deterministic PostgreSQL refusal (SQLSTATE class 22, `23502` and `23514`, which the unit of work maps to `RepositoryError::Refused`); connection, pool and timeout failures stay transient and are tried again. An `occurredAt` that cannot be parsed is a dead letter; one more than 300 seconds (`FUTURE_TOLERANCE`) ahead of the clock is not: it is clamped to now plus 300 seconds, logged as a warning with the metric `user_events_future_clamped_total` and applied, because dropping a revocation for the clock skew of its producer would leave the tokens valid. The reason of a dead letter is a fixed text and never holds a part of the payload.
7. **Two envelopes.** The adapter accepts the neutral envelope `{id, type, occurredAt, data}` and the Symfony Messenger `DomainEventEnvelope` `{eventClass, eventId, occurredOn, body}`, mapping the class names `SessionRevokedEvent`, `AllSessionsRevokedEvent`, `RefreshTokenTheftDetectedEvent` and `UserDeletedEvent` to the event names above. Nothing of that wire format leaves `iam-infrastructure`.
8. **Asynchronous fence.** The consumer never waits for Sync-Fence. It hands the highest policy version of each batch to the coordinator in a task of its own, which waits for the relay to publish the version, fences it and records `revocation_propagation_seconds`, so a gateway pod that does not answer never stalls consumption. `user_events_consumer_lag_seconds` reports how old the event is when it is applied, and the same value, the age of the oldest revocation the consumer holds, feeds the policy status.
9. **External prerequisite.** The User service publishes these events to SQS only today and must publish them to `user.events.v1`. Until it does, the 900-second token lifetime bounds revocation for upstreams that do not check sessions themselves, and the operator revocation API stays available.

## Consequences

- The consumer needs `Read` and `Describe` on the topic and `Read` on the group `iam-control-user-events` for the principal `iam-control` (Strimzi `KafkaUser`).
- A revocation event costs one transaction on the control plane and one version on the state topic; a burst of events is applied one change per event and fenced in batches.
- The cut-off adds the clock skew to the event time, so a user who signs in again within that margin of a logout is refused once.
- `user.deleted` revokes the assignments in the same transaction as the cut-off, so a deleted user cannot keep a role while the cut-off is in force, and every revoked assignment has its own audit record and event.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Gateway pods read `user.events.v1` | rejected | a second topic shares no order with the state topic, so freshness could not be proved across both |
| REST calls from the User service to IAM | rejected | the owner chose the message bus; the operator API stays for administrators |
| Record the event after the transaction | rejected | a crash between the two would apply the event twice |
| Wait for Sync-Fence before the next record | rejected | one slow pod would stall consumption for every user |
