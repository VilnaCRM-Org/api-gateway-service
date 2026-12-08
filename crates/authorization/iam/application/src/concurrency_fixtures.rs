//! Doubles that let a concurrent change commit between the reads of a use case and its commit, for
//! the tests of the changes that a policy version guards (FR-8, FR-22).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iam_domain::{
    DecisionEffect, IamUnitOfWork as _, PolicyEpoch, PolicyEpochRepository, PolicyVersion,
    RepositoryError, ServiceName, SubgraphRegistration, SubgraphRegistrationRepository, WriteMode,
};
use test_support::federation::FakeSubgraphRegistrationRepository;
use test_support::policy_epoch::seeded_policy_epoch;
use test_support::seed::TestRng;
use test_support::unit_of_work::{FakeIamUnitOfWork, iam_change};

/// Commits, on `unit_of_work`, a change that affects decisions and so takes the next policy
/// version, as a concurrent activation or registration does.
pub(crate) async fn commit_concurrently(unit_of_work: &FakeIamUnitOfWork) {
    let change = iam_change(&mut TestRng::from_env(), DecisionEffect::Affected, 0);
    unit_of_work
        .commit(change, WriteMode::Published)
        .await
        .unwrap();
}

/// Lets a concurrent change commit once, at the first call.
#[derive(Debug)]
struct Race {
    unit_of_work: Arc<FakeIamUnitOfWork>,
    pending: AtomicBool,
}

impl Race {
    fn new(unit_of_work: &Arc<FakeIamUnitOfWork>, pending: bool) -> Self {
        Self {
            unit_of_work: Arc::clone(unit_of_work),
            pending: AtomicBool::new(pending),
        }
    }

    async fn run(&self) {
        if self.pending.swap(false, Ordering::SeqCst) {
            commit_concurrently(&self.unit_of_work).await;
        }
    }
}

/// A policy epoch repository whose version is the one of a unit of work at the time of the read,
/// as the stored epoch row is.
#[derive(Debug)]
pub(crate) struct LiveEpochs {
    race: Race,
}

impl LiveEpochs {
    /// The epoch of `unit_of_work`.
    pub(crate) fn following(unit_of_work: &Arc<FakeIamUnitOfWork>) -> Self {
        Self {
            race: Race::new(unit_of_work, false),
        }
    }

    /// The epoch of `unit_of_work`, after whose first read a concurrent change commits.
    pub(crate) fn racing(unit_of_work: &Arc<FakeIamUnitOfWork>) -> Self {
        Self {
            race: Race::new(unit_of_work, true),
        }
    }
}

#[async_trait::async_trait]
impl PolicyEpochRepository for LiveEpochs {
    async fn current(&self) -> Result<PolicyEpoch, RepositoryError> {
        let seeded = seeded_policy_epoch();
        let version = PolicyVersion::new(self.race.unit_of_work.policy_version()).unwrap();
        let epoch = PolicyEpoch::new(
            version,
            seeded.digest(),
            seeded.log_epoch(),
            seeded.relay_epoch(),
            seeded.catalog_epoch(),
        )
        .unwrap();
        self.race.run().await;
        Ok(epoch)
    }
}

/// Subgraph registrations before whose first read a concurrent change commits, as a first
/// activation that commits between the reads of a registration does.
#[derive(Debug)]
pub(crate) struct RacingRegistrations {
    stored: Arc<FakeSubgraphRegistrationRepository>,
    race: Race,
}

impl RacingRegistrations {
    /// The registrations of `stored`, racing a change on `unit_of_work`.
    pub(crate) fn new(
        stored: &Arc<FakeSubgraphRegistrationRepository>,
        unit_of_work: &Arc<FakeIamUnitOfWork>,
    ) -> Self {
        Self {
            stored: Arc::clone(stored),
            race: Race::new(unit_of_work, true),
        }
    }
}

#[async_trait::async_trait]
impl SubgraphRegistrationRepository for RacingRegistrations {
    async fn find(
        &self,
        service: &ServiceName,
    ) -> Result<Option<SubgraphRegistration>, RepositoryError> {
        self.race.run().await;
        self.stored.find(service).await
    }

    async fn find_all(&self) -> Result<Vec<SubgraphRegistration>, RepositoryError> {
        self.race.run().await;
        self.stored.find_all().await
    }
}
