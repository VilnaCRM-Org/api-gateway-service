//! The steps of the authorization scenarios: the rejected attempts that a refused request leaves
//! in the audit log, which the per-replica writer appends within one second.

use std::time::Duration;

use cucumber::then;

use crate::world::AppWorld;

/// The rejected audit records of the action with the reason `forbidden`.
const FORBIDDEN_RECORDS: &str = "SELECT count(*) FROM iam_security_audit_events \
     WHERE outcome = 'rejected' AND action = $1 AND reason = 'forbidden'";

/// The rejected audit records of the action that the escalation guard refused: the buffered
/// writer appends them after the response.
const ESCALATION_RECORDS: &str = "SELECT count(*) FROM iam_security_audit_events \
     WHERE outcome = 'rejected' AND action = $1 AND reason = 'escalation.denied'";

/// The rejected audit records of an action and a reason, joined by `|`: the buffered writer
/// appends them after the response.
const REJECTED_RECORDS: &str = "SELECT count(*) FROM iam_security_audit_events \
     WHERE outcome = 'rejected' AND action || '|' || reason = $1";

/// Every rejected audit record, whatever the action; the value is not used.
const ANY_REJECTED_RECORDS: &str = "SELECT count(*) FROM iam_security_audit_events WHERE outcome = 'rejected' AND $1::text = $1::text";

/// Reads `statement` until it counts `expected` or one second has passed.
async fn wait_for_count(world: &mut AppWorld, statement: &'static str, value: &str, expected: i64) {
    let found = world
        .count_within_one_second(statement, value, expected)
        .await;
    assert_eq!(found, expected, "{value} within one second");
}

#[then(expr = "the audit log should hold {int} forbidden {string} record(s) within one second")]
async fn forbidden_records(world: &mut AppWorld, count: i64, action: String) {
    wait_for_count(world, FORBIDDEN_RECORDS, &action, count).await;
}

#[then("the audit log should hold no rejected record after the writer ran")]
async fn no_rejected_record(world: &mut AppWorld) {
    // The writer flushes twice a second; four flushes later a record of the refused request would be
    // there.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(world.count(ANY_REJECTED_RECORDS, "").await, 0);
}

#[then(
    expr = "the audit log should hold {int} escalation-denied {string} record(s) within one second"
)]
async fn escalation_denied_records(world: &mut AppWorld, count: i64, action: String) {
    wait_for_count(world, ESCALATION_RECORDS, &action, count).await;
}

#[then(
    expr = "the audit log should hold {int} rejected {string} record(s) with reason {string} within one second"
)]
async fn rejected_records(world: &mut AppWorld, count: i64, action: String, reason: String) {
    wait_for_count(
        world,
        REJECTED_RECORDS,
        &format!("{action}|{reason}"),
        count,
    )
    .await;
}
