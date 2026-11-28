//! The wiring of the policy status and the propagation wait (Story 13.7): the ports that the two
//! query handlers read, and their registration on the query bus.

use std::sync::Arc;

use iam_application::{
    GetPolicyStatusQueryHandler, GetPolicyVersionPropagationQueryHandler, PolicyStatusPorts,
    SyncFenceCoordinator,
};
use iam_domain::{
    BootClock, PeerFreshnessReader, PodLister, PropagationStore, PublicationReader,
    UserEventLagReader,
};
use iam_infrastructure::{
    HyperPeerFreshnessClient, IdleUserEventLag, PgPropagationStore, PgPublicationReader,
};
use shared_infrastructure::bus::InMemoryQueryBus;

use super::sync_fence::Fence;
use super::{Adapters, BootstrapError};

/// What the policy status and the propagation wait read besides the policy epoch.
#[derive(Debug, Clone)]
pub struct PropagationAdapters {
    /// The gateway pods of the fleet, the list that Sync-Fence counts with.
    pub pods: Arc<dyn PodLister>,
    /// Waits for the pods to enforce a published version.
    pub coordinator: Arc<SyncFenceCoordinator>,
    /// The boot clock that `t_ack` of a propagation wait is read on.
    pub boot_clock: Arc<dyn BootClock>,
    /// Reads `/internal/freshness` of one pod.
    pub freshness: Arc<dyn PeerFreshnessReader>,
    /// Reads the published head and the oldest unpublished row of the outbox.
    pub publication: Arc<dyn PublicationReader>,
    /// Reads the stored offset of a published version.
    pub store: Arc<dyn PropagationStore>,
    /// Reads the lag of the User service consumer.
    pub user_events: Arc<dyn UserEventLagReader>,
}

impl PropagationAdapters {
    /// The production wiring over the Sync-Fence coordinator of the write path and the pool.
    pub(super) fn connect(fence: &Fence, pool: &sqlx::PgPool) -> Self {
        let (coordinator, boot_clock) = fence;
        Self {
            pods: coordinator.pods(),
            coordinator: Arc::clone(coordinator),
            boot_clock: Arc::clone(boot_clock),
            freshness: Arc::new(HyperPeerFreshnessClient::new()),
            publication: Arc::new(PgPublicationReader::new(pool.clone())),
            store: Arc::new(PgPropagationStore::new(pool.clone())),
            user_events: Arc::new(IdleUserEventLag),
        }
    }
}

/// Registers the handlers of the policy status and the propagation wait; without the adapters
/// (a test that builds the application without Sync-Fence) neither is registered.
pub(super) fn register_propagation_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let Some(propagation) = &adapters.propagation else {
        return Ok(bus);
    };
    let status = GetPolicyStatusQueryHandler::new(PolicyStatusPorts {
        epochs: Arc::clone(&adapters.policy_epochs),
        publication: Arc::clone(&propagation.publication),
        pods: Arc::clone(&propagation.pods),
        freshness: Arc::clone(&propagation.freshness),
        user_events: Arc::clone(&propagation.user_events),
        clock: Arc::clone(&adapters.clock),
    });
    let wait = GetPolicyVersionPropagationQueryHandler::new(
        Arc::clone(&propagation.store),
        Arc::clone(&propagation.coordinator),
        Arc::clone(&propagation.boot_clock),
    );
    Ok(bus.register(status)?.register(wait)?)
}
