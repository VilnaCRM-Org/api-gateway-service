//! The maintained decision corpus of FR-10: every case names the policy, the check and the one
//! correct verdict. A new rule or a fixed defect adds a case here.

use super::corpus_cases::{Assign, CORPUS, Case, Denial, Expect, Expiry};
use super::{NOW, at, decide, project, projects, required, role, role_sets, sensitive};
use crate::policy::decision_policy::{RequiredKey, RoleAssignment};
use crate::value_object::assignment_scope::AssignmentScope;
use crate::value_object::decision_outcome::DecisionVerdict;
use crate::value_object::decision_reason::DecisionReason;
use crate::value_object::scope_set::ScopeSet;

fn assignment(case_assignment: Assign) -> RoleAssignment {
    let Assign(role_number, project_number, expiry) = case_assignment;
    let scope = project_number.map_or(AssignmentScope::Global, |number| {
        AssignmentScope::Project(project(number))
    });
    let expires_at = match expiry {
        Expiry::Never => None,
        Expiry::Passed => Some(at(NOW - 60)),
        Expiry::AtNow => Some(at(NOW)),
        Expiry::Later => Some(at(NOW + 60)),
    };
    RoleAssignment::new(role(role_number), scope, expires_at)
}

fn expected(expect: Expect) -> DecisionVerdict {
    match expect {
        Expect::AllowAll => DecisionVerdict::allow(ScopeSet::All),
        Expect::AllowIn(numbers) => DecisionVerdict::allow(projects(numbers)),
        Expect::Deny(denial, denied) => {
            let reason = match denial {
                Denial::PermissionMissing => DecisionReason::PermissionMissing,
                Denial::ScopeMissing => DecisionReason::ScopeMissing,
            };
            DecisionVerdict::deny(reason, denied.iter().map(|key| (*key).to_owned()).collect())
        }
    }
}

fn run(case: &Case) -> DecisionVerdict {
    let roles = role_sets(case.roles);
    let assignments: Vec<RoleAssignment> =
        case.assignments.iter().copied().map(assignment).collect();
    let keys: Vec<RequiredKey> = case
        .keys
        .iter()
        .map(|(key, is_sensitive)| {
            if *is_sensitive {
                sensitive(key)
            } else {
                required(key)
            }
        })
        .collect();
    decide(&assignments, &roles, &keys, case.project.map(project))
}

#[test]
fn the_corpus_has_zero_false_allows_and_zero_false_denies() {
    let mut false_allows = Vec::new();
    let mut false_denies = Vec::new();
    let mut wrong_details = Vec::new();
    for case in CORPUS {
        let actual = run(case);
        let expected = expected(case.expect);
        match (actual.decision().is_allow(), expected.decision().is_allow()) {
            (true, false) => false_allows.push(case.name),
            (false, true) => false_denies.push(case.name),
            _ if actual != expected => wrong_details.push((case.name, actual)),
            _ => {}
        }
    }

    assert_eq!(false_allows, Vec::<&str>::new(), "false allows");
    assert_eq!(false_denies, Vec::<&str>::new(), "false denies");
    assert_eq!(
        wrong_details,
        Vec::new(),
        "wrong reason, denied list or scopes"
    );
}

#[test]
fn the_corpus_covers_every_reason_the_rule_produces() {
    let reasons: Vec<DecisionReason> = CORPUS
        .iter()
        .map(|case| expected(case.expect).reason())
        .collect();

    for reason in [
        DecisionReason::Allowed,
        DecisionReason::PermissionMissing,
        DecisionReason::ScopeMissing,
    ] {
        assert!(reasons.contains(&reason), "{reason}");
    }
}
