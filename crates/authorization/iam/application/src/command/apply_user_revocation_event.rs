//! Applies a revocation that the User service reported on `user.events.v1` (FR-18, FR-70).
//!
//! The event commits a policy version with its revocation state records, an audit record of the
//! actor `system:user-service` and the event of IAM that announces it, together with the
//! idempotency record of the consumed event, so that a redelivery finds the event recorded and
//! changes nothing.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, EntityVersion, EventEnvelope, IamChange,
    IamChangeParts, IamUnitOfWork, InboundEvent, InboundOutcome, InvalidIamValue, PrunePolicy,
    RepositoryError, RevocationCause, RevocationSource, RevocationStatement, RoleId, RoleName,
    RoleRepository, SecurityAuditEvent, SessionId, SessionRevocation, SessionRevocationId,
    SessionRevoked, SubjectKind, SystemComponent, TokenLifetimeFloor, UserEventPosition,
    UserRevocationEvent, UserRevocationKind, UserRole, UserRolePageQuery, UserRoleRepository,
    UserRoleStamp, UserRoleStatement, UserTokenCutoff, UserTokensCutOff, WriteMode,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use crate::error::IamError;

mod batch;

pub use batch::{EventApplied, UserRevocationApplier};

/// The audit action of a session that the User service revoked.
const SESSION_ACTION: &str = "session.revoke";

/// The audit action of a user cut-off that the User service caused.
const CUTOFF_ACTION: &str = "user_tokens.cut_off";

/// The audit action of an assignment that the deletion of its user revoked.
const ASSIGNMENT_ACTION: &str = "user_role.revoke";

/// The kind of the audit target of a revoked session.
const SESSION_KIND: &str = "session_revocation";

/// The kind of the audit target of a user cut-off.
const USER_KIND: &str = "user";

/// The number of assignments read per page.
const PAGE_LIMIT: u32 = 100;

/// Applies `event`, read at `position`, under the change `change_id`.
///
/// The caller chooses the identifier of the change, so that it can read the receipt after the
/// command returned; the command returns no data, and a redelivered event leaves no receipt.
#[derive(Debug, Clone)]
pub struct ApplyUserRevocationEventCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// The event to apply.
    pub event: UserRevocationEvent,
    /// Where the record of the event lies on the topic.
    pub position: UserEventPosition,
}

impl Command for ApplyUserRevocationEventCommand {
    type Error = IamError;
    const NAME: &'static str = "ApplyUserRevocationEventCommand";
}

/// The ports of [`ApplyUserRevocationEventCommandHandler`].
#[derive(Debug, Clone)]
pub struct ApplyUserRevocationPorts {
    /// Commits the change; it is the unit of work that waits for nothing, because the consumer
    /// never waits for Sync-Fence.
    pub unit_of_work: Arc<dyn IamUnitOfWork>,
    /// The longest `MAX_TOKEN_LIFETIME` ever configured.
    pub floor: Arc<dyn TokenLifetimeFloor>,
    /// Reads the assignments of a deleted user.
    pub user_roles: Arc<dyn UserRoleRepository>,
    /// Reads the roles of those assignments.
    pub roles: Arc<dyn RoleRepository>,
    /// The current time.
    pub clock: Arc<dyn Clock>,
    /// The identifier source.
    pub uuid_generator: Arc<dyn UuidGenerator>,
}

/// The configured values of [`ApplyUserRevocationEventCommandHandler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyUserRevocationSettings {
    /// `MAX_TOKEN_LIFETIME`, which applies while the floor holds no value.
    pub configured_lifetime: Duration,
    /// `JWT_CLOCK_SKEW`: added to the time of an event that cuts tokens off, because the clocks of
    /// the User service pods may differ from this one.
    pub clock_skew: Duration,
}

/// Handles [`ApplyUserRevocationEventCommand`].
///
/// `user.session.revoked` records the session as revoked with the source `user-service`;
/// `user.all_sessions_revoked` and `user.refresh_token_theft_detected` set the cut-off of the user
/// to the time of the event plus the clock skew; `user.deleted` sets the same cut-off and revokes
/// every assignment of the user. Every record takes the source `user-service`; the change takes
/// access away, so it is revocation-class. An event whose id is recorded already changes nothing.
#[derive(Debug)]
pub struct ApplyUserRevocationEventCommandHandler {
    ports: ApplyUserRevocationPorts,
    settings: ApplyUserRevocationSettings,
}

/// What a change is made of before its identifier and its policy effect are set.
struct Built {
    statements: Vec<ChangeStatement>,
    events: Vec<EventEnvelope>,
    audit: SecurityAuditEvent,
    related: Vec<SecurityAuditEvent>,
    revoked_assignments: Option<u32>,
}

/// Who is revoked, by whom, when, and how long the records stay.
#[derive(Debug, Clone, Copy)]
struct Revoking<'a> {
    event: &'a UserRevocationEvent,
    actor: &'a ActorRef,
    now: SystemTime,
    policy: PrunePolicy,
}

/// What the audit record of the change names.
struct Audited {
    action: &'static str,
    kind: &'static str,
    target_id: String,
    after: String,
}

/// The names of the roles that the changes of one batch read, so that a role is read once however
/// many deleted users hold it; `None` for a role that no longer exists.
#[derive(Debug, Default)]
struct RoleNames(HashMap<RoleId, Option<RoleName>>);

impl RoleNames {
    /// The name of the role `id`, read from `roles` the first time it is asked for.
    async fn of(
        &mut self,
        roles: &dyn RoleRepository,
        id: RoleId,
    ) -> Result<Option<RoleName>, IamError> {
        if let Some(name) = self.0.get(&id) {
            return Ok(name.clone());
        }
        let name = roles
            .find_by_id(id)
            .await?
            .map(|role| role.parts().name.clone());
        self.0.insert(id, name.clone());
        Ok(name)
    }
}

/// One revoked assignment: its statement, its events and its audit record.
struct Revoked {
    statement: ChangeStatement,
    events: Vec<EventEnvelope>,
    audit: SecurityAuditEvent,
}

impl ApplyUserRevocationEventCommandHandler {
    /// A handler over `ports` with the configured `settings`.
    #[must_use]
    pub const fn new(
        ports: ApplyUserRevocationPorts,
        settings: ApplyUserRevocationSettings,
    ) -> Self {
        Self { ports, settings }
    }

    /// How long the records of a revocation stay: the longest token lifetime ever configured.
    async fn prune_policy(&self) -> Result<PrunePolicy, IamError> {
        let longest = self
            .ports
            .floor
            .longest()
            .await?
            .map_or(self.settings.configured_lifetime, |floor| {
                floor.max(self.settings.configured_lifetime)
            });
        Ok(PrunePolicy::new(longest))
    }

    async fn apply(&self, command: ApplyUserRevocationEventCommand) -> Result<(), IamError> {
        let now = self.ports.clock.now();
        let policy = self.prune_policy().await?;
        let change = self
            .change_of(command, policy, now, &mut RoleNames::default())
            .await?;
        match self
            .ports
            .unit_of_work
            .commit(change, WriteMode::Published)
            .await
        {
            Ok(_receipt) => Ok(()),
            Err(RepositoryError::AlreadyExists) => {
                log_redelivered();
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The change of the command: the record of the consumed event, the revocation statements,
    /// the events and the audit records. The names of the roles it reads are kept in `names`.
    async fn change_of(
        &self,
        command: ApplyUserRevocationEventCommand,
        policy: PrunePolicy,
        now: SystemTime,
        names: &mut RoleNames,
    ) -> Result<IamChange, IamError> {
        let ApplyUserRevocationEventCommand {
            change_id,
            event,
            position,
        } = command;
        let actor = ActorRef::System(SystemComponent::UserService);
        let revoking = Revoking {
            event: &event,
            actor: &actor,
            now,
            policy,
        };
        let built = match &event.kind {
            UserRevocationKind::SessionRevoked { session } => {
                self.session_parts(&revoking, session)?
            }
            UserRevocationKind::AllSessionsRevoked
            | UserRevocationKind::RefreshTokenTheftDetected => self.cutoff_parts(&revoking)?,
            UserRevocationKind::UserDeleted => self.deletion_parts(&revoking, names).await?,
        };
        let Built {
            statements,
            events,
            audit,
            related,
            revoked_assignments,
        } = built;
        let recorded =
            ChangeStatement::from(RevocationStatement::Inbound(inbound(&event, position, now)));
        let change = IamChange::new(IamChangeParts {
            change_id,
            effect: DecisionEffect::RevocationClass,
            statements: std::iter::once(recorded).chain(statements).collect(),
            events,
            audit,
            entity_version: EntityVersion::INITIAL,
            idempotency: None,
        })?
        .with_related_audits(related)?;
        Ok(match revoked_assignments {
            Some(count) => change.with_revoked_assignments(count),
            None => change,
        })
    }

    /// The statement, event and audit record of one revoked session.
    fn session_parts(
        &self,
        revoking: &Revoking<'_>,
        session: &SessionId,
    ) -> Result<Built, IamError> {
        let Revoking {
            event,
            actor,
            now,
            policy,
        } = *revoking;
        let prune_after = policy
            .prune_after(now, None)
            .ok_or(InvalidIamValue::AuditTimestamp)?;
        let id = SessionRevocationId::from_uuid(self.ports.uuid_generator.generate());
        let announced = SessionRevoked {
            event_id: self.ports.uuid_generator.generate(),
            revocation_id: id,
            session: session.clone(),
            user: event.user,
            source: RevocationSource::UserService,
            actor: actor.clone(),
            occurred_at: now,
            prune_after,
        };
        let statement = RevocationStatement::Session(SessionRevocation {
            id,
            session: session.clone(),
            user: event.user,
            source: RevocationSource::UserService,
            revoked_by: actor.clone(),
            revoked_at: now,
            prune_after,
        });
        let audited = Audited {
            action: SESSION_ACTION,
            kind: SESSION_KIND,
            target_id: id.to_string(),
            after: format!("sessions=1 user={}", event.user),
        };
        let audit = self.audit(revoking, audited)?;
        Ok(Built {
            statements: vec![ChangeStatement::from(statement)],
            events: vec![EventEnvelope::of(&announced)?],
            audit,
            related: Vec::new(),
            revoked_assignments: None,
        })
    }

    /// The statement, event and audit record of the cut-off of the user's tokens at the time of
    /// the event plus the clock skew.
    fn cutoff_parts(&self, revoking: &Revoking<'_>) -> Result<Built, IamError> {
        let Revoking {
            event,
            actor,
            now,
            policy,
        } = *revoking;
        let cutoff_at = event
            .cutoff_at(self.settings.clock_skew)
            .ok_or(InvalidIamValue::AuditTimestamp)?;
        let prune_after = policy
            .prune_after(now, Some(cutoff_at))
            .ok_or(InvalidIamValue::AuditTimestamp)?;
        let statement = RevocationStatement::UserCutoff(UserTokenCutoff {
            user: event.user,
            tokens_valid_after: cutoff_at,
            source: RevocationSource::UserService,
            updated_at: now,
            prune_after,
        });
        let announced = UserTokensCutOff {
            event_id: self.ports.uuid_generator.generate(),
            user: event.user,
            tokens_valid_after: cutoff_at,
            source: RevocationSource::UserService,
            actor: actor.clone(),
            occurred_at: now,
            prune_after,
        };
        let audited = Audited {
            action: CUTOFF_ACTION,
            kind: USER_KIND,
            target_id: event.user.to_string(),
            after: "user cut-off set".to_owned(),
        };
        let audit = self.audit(revoking, audited)?;
        Ok(Built {
            statements: vec![ChangeStatement::from(statement)],
            events: vec![EventEnvelope::of(&announced)?],
            audit,
            related: Vec::new(),
            revoked_assignments: None,
        })
    }

    /// The cut-off of the deleted user and the revocation of every assignment of the user, each
    /// with its event and audit record.
    async fn deletion_parts(
        &self,
        revoking: &Revoking<'_>,
        names: &mut RoleNames,
    ) -> Result<Built, IamError> {
        let mut built = self.cutoff_parts(revoking)?;
        let revoked = self.revoke_assignments(revoking, names).await?;
        let count = u32::try_from(revoked.len()).unwrap_or(u32::MAX);
        for one in revoked {
            built.statements.push(one.statement);
            built.events.extend(one.events);
            built.related.push(one.audit);
        }
        built.revoked_assignments = Some(count);
        Ok(built)
    }

    /// Revokes every assignment of the user, expired ones included, page by page.
    async fn revoke_assignments(
        &self,
        revoking: &Revoking<'_>,
        names: &mut RoleNames,
    ) -> Result<Vec<Revoked>, IamError> {
        let mut revoked = Vec::new();
        let mut after = None;
        let mut more = true;
        while more {
            let query = UserRolePageQuery {
                limit: PAGE_LIMIT,
                after,
                subject_kind: Some(SubjectKind::User),
                subject_id: Some(revoking.event.user.to_string()),
                role_id: None,
                project_id: None,
                include_expired: true,
                now: revoking.now,
            };
            let page = self.ports.user_roles.find_page(&query).await?;
            after = page.last().map(|last| last.parts().id);
            more = page.len() >= usize::try_from(PAGE_LIMIT).unwrap_or(usize::MAX);
            for user_role in page {
                revoked.extend(self.revoke_one(revoking, user_role, names).await?);
            }
        }
        Ok(revoked)
    }

    /// The revocation of one assignment; none when its role no longer exists, which revoked it.
    async fn revoke_one(
        &self,
        revoking: &Revoking<'_>,
        mut user_role: UserRole,
        names: &mut RoleNames,
    ) -> Result<Option<Revoked>, IamError> {
        let before = user_role.parts().clone();
        let Some(name) = names.of(self.ports.roles.as_ref(), before.role_id).await? else {
            return Ok(None);
        };
        let stamp = UserRoleStamp {
            event_id: self.ports.uuid_generator.generate(),
            actor: revoking.actor.clone(),
            occurred_at: revoking.now,
        };
        let cause = RevocationCause::UserDeleted;
        user_role.revoke(Some(before.version), name, cause, stamp)?;
        let held = format!(
            "subject={} role={} scope={} version={}",
            before.subject,
            before.role_id,
            before.scope,
            before.version.value()
        );
        let ended = format!(
            "revoked version={} cause={}",
            user_role.parts().version.value(),
            RevocationCause::UserDeleted.as_str()
        );
        let record = ChangeRecord {
            action: ASSIGNMENT_ACTION,
            kind: "user_role",
            target_id: before.id.to_string(),
            actor: revoking.actor,
            occurred_at: revoking.now,
            before: Some(held),
            after: ended,
            idempotency: None,
        };
        let audit = committed(self.ports.uuid_generator.as_ref(), record)?;
        Ok(Some(Revoked {
            events: user_role.pull_envelopes()?,
            statement: ChangeStatement::SaveUserRole(Box::new(UserRoleStatement::update(
                &user_role,
                before.version,
            ))),
            audit,
        }))
    }

    /// The committed audit record of the change, with the actor `system:user-service`.
    fn audit(
        &self,
        revoking: &Revoking<'_>,
        audited: Audited,
    ) -> Result<SecurityAuditEvent, IamError> {
        committed(
            self.ports.uuid_generator.as_ref(),
            ChangeRecord {
                action: audited.action,
                kind: audited.kind,
                target_id: audited.target_id,
                actor: revoking.actor,
                occurred_at: revoking.now,
                before: None,
                after: audited.after,
                idempotency: None,
            },
        )
    }
}

/// The idempotency record of the consumed event, which the change writes with the revocation.
fn inbound(
    event: &UserRevocationEvent,
    position: UserEventPosition,
    now: SystemTime,
) -> InboundEvent {
    InboundEvent {
        event_id: event.event_id,
        topic: position.topic,
        partition: position.partition,
        offset: position.offset,
        event_type: event.kind.event_type().to_owned(),
        outcome: InboundOutcome::Applied,
        error: None,
        processed_at: now,
    }
}

/// A redelivered event is routine at least once, so it is logged at debug level.
fn log_redelivered() {
    tracing::debug!("a User service event that was applied before was delivered again");
}

#[async_trait::async_trait]
impl CommandHandler<ApplyUserRevocationEventCommand> for ApplyUserRevocationEventCommandHandler {
    async fn handle(&self, command: ApplyUserRevocationEventCommand) -> Result<(), IamError> {
        self.apply(command).await
    }
}

#[cfg(test)]
mod tests;
