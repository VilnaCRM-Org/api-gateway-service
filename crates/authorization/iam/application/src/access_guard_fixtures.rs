//! A guard over a fake policy, for the tests of the resolvers that repeat the caller rule.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use iam_domain::{
    AssignmentScope, CompiledRoleSet, GrantStatus, GraphQlSchemaParser as _, PermissionGrant,
    PolicyReadRepository, RepositoryError, RoleAssignment, RoleId, ServiceCatalog, ServiceName,
    SubjectPolicy, SubjectRef,
};
use shared_domain::Uuid;
use test_support::bus::FakeCommandBus;
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::policy_epoch::seeded_policy_epoch;
use test_support::policy_read::FakePolicyReadRepository;
use test_support::token::FakeTokenRepository;

use crate::access_decision_service::AccessDecisionService;
use crate::command::record_rejected_attempt::RecordRejectedAttemptCommand;
use crate::error::IamError;
use crate::fixtures::USER;
use crate::graphql::authorization::CallerRuleCheck;
use crate::iam_access_guard::IamAccessGuard;
use crate::service_catalog_loader::ServiceCatalogLoader;

/// The refusals that a guard offered to the audit log.
pub(crate) type Recorded = Arc<Mutex<Vec<RecordRejectedAttemptCommand>>>;

/// The caller rule over a user (the one of `fixtures::principal`) who holds `grants` globally.
pub(crate) fn caller_check(grants: &[&str]) -> (CallerRuleCheck, Recorded) {
    caller_check_over(&[], grants)
}

/// Like [`caller_check`], over a catalogue of IAM's own GraphQL schema `sdl` (none when empty).
pub(crate) fn caller_check_over(sdl: &[&str], grants: &[&str]) -> (CallerRuleCheck, Recorded) {
    guard_over(Arc::new(policy_over(sdl, grants)))
}

/// How many times a [`counted_caller_check_over`] read the policy of a subject: once per decision.
pub(crate) type PolicyReads = Arc<AtomicUsize>;

/// Like [`caller_check_over`], over a policy that counts the reads of the subject policy and
/// yields to the runtime in every read, as a database does, so that concurrent resolvers
/// interleave.
pub(crate) fn counted_caller_check_over(
    sdl: &[&str],
    grants: &[&str],
) -> (CallerRuleCheck, Recorded, PolicyReads) {
    let reads: PolicyReads = Arc::default();
    let policy = YieldingPolicy {
        inner: policy_over(sdl, grants),
        subject_reads: Arc::clone(&reads),
    };
    let (check, recorded) = guard_over(Arc::new(policy));
    (check, recorded, reads)
}

/// A policy that yields in every read, and counts the subject reads.
#[derive(Debug)]
struct YieldingPolicy {
    inner: FakePolicyReadRepository,
    subject_reads: PolicyReads,
}

#[async_trait]
impl PolicyReadRepository for YieldingPolicy {
    async fn read_subject_policy(
        &self,
        subject: &SubjectRef,
    ) -> Result<SubjectPolicy, RepositoryError> {
        self.subject_reads.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.inner.read_subject_policy(subject).await
    }

    async fn read_service_catalog(
        &self,
        service: &ServiceName,
    ) -> Result<Option<ServiceCatalog>, RepositoryError> {
        tokio::task::yield_now().await;
        self.inner.read_service_catalog(service).await
    }
}

/// A policy in which the user of `fixtures::principal` holds `grants` globally, with a catalogue
/// of IAM's own GraphQL schema `sdl`.
fn policy_over(sdl: &[&str], grants: &[&str]) -> FakePolicyReadRepository {
    let role = RoleId::parse("00000000-0000-7000-8000-000000000101").unwrap();
    let compiled = CompiledRoleSet::compile(
        grants
            .iter()
            .map(|raw| (PermissionGrant::parse(raw).unwrap(), GrantStatus::Active)),
    );
    let subject = SubjectPolicy::new(
        seeded_policy_epoch(),
        vec![RoleAssignment::new(role, AssignmentScope::Global, None)],
        BTreeMap::from([(role, compiled)]),
    );
    let catalog = ServiceCatalog::new(
        ServiceName::iam().clone(),
        seeded_policy_epoch(),
        Vec::new(),
        sdl.iter()
            .map(|text| {
                crate::graphql::AsyncGraphQlSchemaParser
                    .parse(text)
                    .unwrap()
            })
            .collect(),
    );
    FakePolicyReadRepository::new()
        .with_catalog(catalog)
        .with_subject(SubjectRef::user(Uuid::parse(USER).unwrap()), subject)
}

/// The caller rule over a guard that decides with `policy` and records its refusals.
fn guard_over(policy: Arc<dyn PolicyReadRepository>) -> (CallerRuleCheck, Recorded) {
    let decisions = AccessDecisionService::new(
        Arc::new(FakeTokenRepository::new()),
        ServiceCatalogLoader::new(Arc::clone(&policy)),
        policy,
        Arc::new(FixedClock::at(std::time::SystemTime::UNIX_EPOCH)),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );
    let recorded: Recorded = Arc::default();
    let sink = Arc::clone(&recorded);
    let bus = FakeCommandBus::handling::<RecordRejectedAttemptCommand, _>(move |command| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(command);
        Ok::<(), IamError>(())
    });
    let guard = Arc::new(IamAccessGuard::new(Arc::new(decisions), Arc::new(bus)));
    (CallerRuleCheck::new(guard), recorded)
}

/// The audit actions of the refusals that a guard offered, in order.
pub(crate) fn refused_actions(recorded: &Recorded) -> Vec<String> {
    recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|command| command.action.as_str().to_owned())
        .collect()
}
