//! The writes of the upstreams that IAM manages itself: the one of its own management API and one
//! for each reviewed service (Story 16.7).

use std::time::SystemTime;

use iam_domain::{
    ActorRef, ChangeId, DecisionEffect, EntityVersion, IamChange, IamChangeParts, IamUnitOfWork,
    SystemComponent, Upstream, UpstreamFields, UpstreamId, UpstreamParts, UpstreamStamp,
    UpstreamStatement, WriteMode,
};
use shared_domain::{Clock, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use crate::error::IamError;

/// The audited action of a seeded upstream.
const UPSTREAM_CREATE: &str = "upstream.create";

/// The audited action of a restored upstream.
const UPSTREAM_UPDATE: &str = "upstream.update";

/// The actor of every change of a seed.
pub(super) const fn actor() -> ActorRef {
    ActorRef::System(SystemComponent::Bootstrap)
}

/// Writes one system upstream per change, as `system:bootstrap`.
#[derive(Debug, Clone, Copy)]
pub(super) struct SystemUpstreamWriter<'a> {
    /// Commits the change.
    pub unit_of_work: &'a dyn IamUnitOfWork,
    /// The time of the change.
    pub clock: &'a dyn Clock,
    /// The identifier source.
    pub uuid_generator: &'a dyn UuidGenerator,
}

impl SystemUpstreamWriter<'_> {
    /// Inserts the upstream as a system entry and returns its identifier.
    pub(super) async fn insert(
        &self,
        fields: UpstreamFields,
        effect: DecisionEffect,
    ) -> Result<UpstreamId, IamError> {
        let now = self.clock.now();
        let id = UpstreamId::from_uuid(self.uuid_generator.generate());
        let service = fields.settings().catalog_service().clone();
        let stamp = self.stamp(now);
        let mut upstream = Upstream::create(id, fields, true, stamp);
        let events = upstream.pull_envelopes()?;
        let record = ChangeRecord {
            action: UPSTREAM_CREATE,
            kind: "upstream",
            target_id: id.to_string(),
            actor: &actor(),
            occurred_at: now,
            before: None,
            after: format!("catalogService={service} version=1 system=true"),
            idempotency: None,
        };
        let audit = committed(self.uuid_generator, record)?;
        let change = IamChange::new(IamChangeParts {
            change_id: ChangeId::from_uuid(self.uuid_generator.generate()),
            effect,
            statements: vec![UpstreamStatement::insert(&upstream).into()],
            events,
            audit,
            entity_version: EntityVersion::INITIAL,
            idempotency: None,
        })?;
        self.commit(change).await?;
        Ok(id)
    }

    /// Updates the stored upstream to the seeded settings and sets `system` explicitly, so that a
    /// non-system occupant becomes the system entry.
    pub(super) async fn update(
        &self,
        upstream: Upstream,
        fields: UpstreamFields,
        effect: DecisionEffect,
    ) -> Result<(), IamError> {
        let now = self.clock.now();
        let before = upstream.parts().clone();
        let mut upstream = Upstream::restore(UpstreamParts {
            system: true,
            ..before.clone()
        });
        upstream.update(Some(before.version), fields, self.stamp(now))?;
        let events = upstream.pull_envelopes()?;
        let record = ChangeRecord {
            action: UPSTREAM_UPDATE,
            kind: "upstream",
            target_id: before.id.to_string(),
            actor: &actor(),
            occurred_at: now,
            before: Some(format!(
                "catalogService={} version={} system={}",
                before.settings.catalog_service(),
                before.version.value(),
                before.system
            )),
            after: format!(
                "catalogService={} version={} system=true",
                upstream.parts().settings.catalog_service(),
                upstream.parts().version.value()
            ),
            idempotency: None,
        };
        let audit = committed(self.uuid_generator, record)?;
        let change = IamChange::new(IamChangeParts {
            change_id: ChangeId::from_uuid(self.uuid_generator.generate()),
            effect,
            statements: vec![UpstreamStatement::update(&upstream, before.version).into()],
            events,
            audit,
            entity_version: upstream.parts().version,
            idempotency: None,
        })?;
        self.commit(change).await
    }

    fn stamp(&self, occurred_at: SystemTime) -> UpstreamStamp {
        UpstreamStamp {
            event_id: self.uuid_generator.generate(),
            actor: actor(),
            occurred_at,
        }
    }

    async fn commit(&self, change: IamChange) -> Result<(), IamError> {
        self.unit_of_work
            .commit(change, WriteMode::Published)
            .await?;
        Ok(())
    }
}
