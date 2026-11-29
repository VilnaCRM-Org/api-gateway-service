use std::time::SystemTime;

use iam_domain::{ActorRef, RoleId};
use shared_domain::Uuid;

use super::{RoleAttempt, refuse_system_role};
use crate::error::IamError;
use crate::rejected_attempt_fixtures::FakeRejectedAttemptLog;

const ACTOR: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

fn attempt<'a>(actor: &'a ActorRef, action: &'static str) -> RoleAttempt<'a> {
    RoleAttempt {
        action,
        role_id: RoleId::parse(ROLE).unwrap(),
        actor,
        occurred_at: SystemTime::UNIX_EPOCH,
    }
}

#[test]
fn a_refusal_of_a_system_role_is_forbidden_and_offered_to_the_buffer() {
    let log = FakeRejectedAttemptLog::new();
    let actor = ActorRef::User(Uuid::parse(ACTOR).unwrap());

    let error = refuse_system_role(&log, attempt(&actor, "role.update"));

    assert!(matches!(error, IamError::Forbidden), "{error:?}");
    assert_eq!(log.offered().len(), 1);
}

#[test]
fn an_action_that_breaks_the_audit_format_is_an_internal_error_and_offers_nothing() {
    let log = FakeRejectedAttemptLog::new();
    let actor = ActorRef::User(Uuid::parse(ACTOR).unwrap());

    let error = refuse_system_role(&log, attempt(&actor, "update"));

    assert!(matches!(error, IamError::Internal(_)), "{error:?}");
    assert_eq!(log.offered(), Vec::new());
}
