//! A buffer of refused requests for the tests of the use cases that offer or drain them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use iam_domain::{
    AssignmentScope, AttemptSummary, CompiledRoleSet, PermissionGrant, PermissionGrantSet,
    PolicyReadRepository, RejectedAttempt, RejectedAttemptBuffer, RejectedAttemptLog,
    RoleAssignment, RoleId, SubjectPolicy, SubjectRef,
};
use shared_domain::Uuid;
use test_support::clock::FixedClock;
use test_support::graphql_permission::FakeGraphQlPermissionRepository;
use test_support::policy_epoch::seeded_policy_epoch;
use test_support::policy_read::FakePolicyReadRepository;
use test_support::rest_permission::FakeRestPermissionRepository;
use test_support::role::FakeRoleRepository;
use test_support::startup_lock::FakeStartupLock;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::user_role::FakeUserRoleRepository;

use crate::administrator_safeguard::{AdministratorSafeguard, SafeguardPorts};
use crate::guarded_unit_of_work::{GuardReads, GuardedUnitOfWork};

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The domain buffer behind the port, remembering every attempt that was offered.
#[derive(Debug, Default)]
pub(crate) struct FakeRejectedAttemptLog {
    buffer: Mutex<RejectedAttemptBuffer>,
    offered: Mutex<Vec<RejectedAttempt>>,
}

impl FakeRejectedAttemptLog {
    /// An empty buffer.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Every attempt offered so far, in order.
    pub(crate) fn offered(&self) -> Vec<RejectedAttempt> {
        locked(&self.offered).clone()
    }
}

impl RejectedAttemptLog for FakeRejectedAttemptLog {
    fn offer(&self, attempt: RejectedAttempt) {
        locked(&self.offered).push(attempt.clone());
        locked(&self.buffer).offer(attempt);
    }

    fn drain(&self, now: SystemTime) -> Vec<AttemptSummary> {
        locked(&self.buffer).drain(now)
    }

    fn requeue(&self, summaries: Vec<AttemptSummary>) {
        locked(&self.buffer).requeue(summaries);
    }
}

/// A guarded unit of work over `inner` whose actors hold no assignment, so that they may change
/// only what asks for no grant key; it reads `roles` and `user_roles`, offers refusals to
/// `attempts` and reads the time `clock`.
pub(crate) fn guarded_over(
    inner: Arc<FakeIamUnitOfWork>,
    roles: Arc<FakeRoleRepository>,
    user_roles: Arc<FakeUserRoleRepository>,
    attempts: &Arc<FakeRejectedAttemptLog>,
    clock: SystemTime,
) -> Arc<GuardedUnitOfWork> {
    guarded_reading(
        inner,
        (roles, user_roles),
        attempts,
        clock,
        Arc::new(FakePolicyReadRepository::new()),
    )
}

/// [`guarded_over`] that reads the policy of its actors from `policy`.
pub(crate) fn guarded_reading(
    inner: Arc<FakeIamUnitOfWork>,
    (roles, user_roles): (Arc<FakeRoleRepository>, Arc<FakeUserRoleRepository>),
    attempts: &Arc<FakeRejectedAttemptLog>,
    clock: SystemTime,
    policy: Arc<dyn PolicyReadRepository>,
) -> Arc<GuardedUnitOfWork> {
    let log: Arc<dyn RejectedAttemptLog> = Arc::<FakeRejectedAttemptLog>::clone(attempts);
    let safeguard = AdministratorSafeguard::new(
        SafeguardPorts {
            roles: Arc::<FakeRoleRepository>::clone(&roles),
            user_roles,
            rejected_attempts: Arc::<dyn RejectedAttemptLog>::clone(&log),
            startup_lock: Arc::new(FakeStartupLock::new()),
        },
        Arc::new(FixedClock::at(clock)),
    );
    Arc::new(GuardedUnitOfWork::new(
        inner,
        GuardReads {
            policy,
            roles,
            rest_permissions: Arc::new(FakeRestPermissionRepository::new()),
            graphql_permissions: Arc::new(FakeGraphQlPermissionRepository::new()),
            rejected_attempts: log,
        },
        Arc::new(safeguard),
        Arc::new(FixedClock::at(clock)),
    ))
}

/// The role through which [`policy_holding`] gives its user the keys; no stored role has it.
const HELD_ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-00000000fe01";

/// Policy reads in which the user `user` holds exactly `grants` through one global assignment.
pub(crate) fn policy_holding(user: &str, grants: &[&str]) -> Arc<dyn PolicyReadRepository> {
    let role = RoleId::parse(HELD_ROLE).unwrap();
    let set = CompiledRoleSet::from_active(
        &PermissionGrantSet::new(
            grants
                .iter()
                .map(|grant| PermissionGrant::parse(grant).unwrap()),
        )
        .unwrap(),
    );
    let policy = SubjectPolicy::new(
        seeded_policy_epoch(),
        vec![RoleAssignment::new(role, AssignmentScope::Global, None)],
        BTreeMap::from([(role, set)]),
    );
    Arc::new(
        FakePolicyReadRepository::new()
            .with_subject(SubjectRef::user(Uuid::parse(user).unwrap()), policy),
    )
}
