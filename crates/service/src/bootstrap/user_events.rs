//! The wiring of the consumer of the User service events (Story 13.5, FR-18): the source of the
//! topic, the handler that applies one event and the consumer over both. The consumer is built
//! only when `USER_EVENTS_TOPIC` is set, and it runs under `service serve` only.

use std::sync::Arc;
use std::time::Duration;

use iam_application::{
    ApplyUserRevocationEventCommandHandler, ApplyUserRevocationPorts, ApplyUserRevocationSettings,
    RevocationFence, UserEventConsumer, UserEventConsumerPorts, UserEventConsumerSettings,
    UserEventLagGauge,
};
use iam_domain::UserEventSource;
use iam_infrastructure::{KrafkaUserEventSource, UserEventSettings};
use shared_infrastructure::clock::SystemClock;

use super::sync_fence::Fence;
use super::{Adapters, PropagationAdapters};
use crate::config::Config;

/// How long the consumer waits after a failed poll or a failed apply before it tries again.
const RETRY_DELAY: Duration = Duration::from_secs(1);

/// What the consumer of the User service events needs from the composition root.
#[derive(Debug, Clone)]
pub struct UserEventAdapters {
    /// The topic `USER_EVENTS_TOPIC`, read as a member of `USER_EVENTS_CONSUMER_GROUP`.
    pub source: Arc<dyn UserEventSource>,
    /// How far the consumer is behind, which the policy status reads.
    pub lag: UserEventLagGauge,
    /// The pauses and waits of the consumer.
    pub settings: UserEventConsumerSettings,
    /// `JWT_CLOCK_SKEW`: added to the time of an event that cuts a user's tokens off.
    pub clock_skew: Duration,
}

impl UserEventAdapters {
    /// The production wiring; none when `USER_EVENTS_TOPIC` is unset. Nothing here touches the
    /// network: the consumer joins its group when it first polls.
    #[must_use]
    pub fn connect(config: &Config) -> Option<Self> {
        let events = config.user_events.as_ref()?;
        let source = KrafkaUserEventSource::new(
            &config.kafka,
            UserEventSettings {
                topic: events.topic.clone(),
                group: events.group.clone(),
                client_id: events.client_id.clone(),
            },
            Arc::new(SystemClock),
        );
        Some(Self {
            source: Arc::new(source),
            lag: UserEventLagGauge::new(),
            settings: UserEventConsumerSettings {
                retry_delay: RETRY_DELAY,
                publish_wait: config.relay.publish_wait_timeout,
            },
            clock_skew: config.tokens.jwt.lifetime.clock_skew(),
        })
    }
}

/// The Sync-Fence adapters of the policy status, which read the lag of the consumer of the User
/// service events when one is configured, and the adapters of that consumer.
pub(super) fn wire(
    config: &Config,
    fence: &Fence,
    pool: &sqlx::PgPool,
) -> (PropagationAdapters, Option<UserEventAdapters>) {
    let user_events = UserEventAdapters::connect(config);
    let propagation = with_lag(
        PropagationAdapters::connect(fence, pool),
        user_events.as_ref(),
    );
    (propagation, user_events)
}

/// `propagation` with the lag of the consumer, which the policy status reads, instead of the lag
/// of a consumer that does not exist; unchanged when no consumer is configured.
pub(super) fn with_lag(
    mut propagation: PropagationAdapters,
    user_events: Option<&UserEventAdapters>,
) -> PropagationAdapters {
    if let Some(user_events) = user_events {
        propagation.user_events = Arc::new(user_events.lag.clone());
    }
    propagation
}

/// The consumer over the adapters; none when `USER_EVENTS_TOPIC` is unset, and none without the
/// Sync-Fence adapters, which the asynchronous fence of the consumed revocations needs.
///
/// It commits through the unit of work that waits for nothing, because the consumer never waits
/// for Sync-Fence.
pub(super) fn consumer(adapters: &Adapters) -> Option<UserEventConsumer> {
    let events = adapters.user_events.as_ref()?;
    let propagation = adapters.propagation.as_ref()?;
    let handler = ApplyUserRevocationEventCommandHandler::new(
        ApplyUserRevocationPorts {
            unit_of_work: Arc::clone(&adapters.unit_of_work),
            floor: Arc::clone(&adapters.token_lifetime_floor),
            user_roles: Arc::clone(&adapters.user_roles),
            roles: Arc::clone(&adapters.roles),
            clock: Arc::clone(&adapters.clock),
            uuid_generator: Arc::clone(&adapters.uuid_generator),
        },
        ApplyUserRevocationSettings {
            configured_lifetime: adapters.max_token_lifetime,
            clock_skew: events.clock_skew,
        },
    );
    Some(UserEventConsumer::new(
        UserEventConsumerPorts {
            source: Arc::clone(&events.source),
            handler: Arc::new(handler),
            revocations: Arc::clone(&adapters.revocations),
            receipts: Arc::clone(&adapters.change_receipts),
            propagation: Arc::clone(&propagation.store),
            fence: Some(RevocationFence {
                coordinator: Arc::clone(&propagation.coordinator),
                boot_clock: Arc::clone(&propagation.boot_clock),
            }),
            clock: Arc::clone(&adapters.clock),
            uuid_generator: Arc::clone(&adapters.uuid_generator),
            lag: events.lag.clone(),
        },
        events.settings,
    ))
}

#[cfg(test)]
mod tests;
