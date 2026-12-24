//! The writes that give a subject a system role as `system:bootstrap`, shared by the bootstrap of
//! the first administrator and the seed of the service principals.

use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ActorRef, AssignmentScope, AuditAction, AuditOutcome, AuditSummary, AuditTarget, ChangeId,
    ChangeStatement, DecisionEffect, EntityVersion, EventEnvelope, IamChange, IamChangeParts,
    IamUnitOfWork, PermissionGrant, PermissionGrantSet, PrivilegedGrants, Role, RoleFields, RoleId,
    RoleKind, RolePageQuery, RoleParts, RoleRepository, RoleStamp, RoleStatement,
    SecurityAuditEvent, SecurityAuditEventId, SecurityAuditEventParts, SubjectRef, SystemComponent,
    UserRole, UserRoleAssignment, UserRoleId, UserRolePageQuery, UserRoleRepository, UserRoleStamp,
    UserRoleStatement, WriteMode,
};
use shared_domain::{Clock, UuidGenerator};

use crate::command::set_role_permissions::privileged_alert::{
    AlertStamp, added_privileged, alerts,
};
use crate::command::update_user_role::summary_of;
use crate::error::IamError;

/// The number of roles or assignments that one read asks for.
pub(crate) const PAGE: u32 = 100;

/// The actor of every change of the bootstrap.
const fn actor() -> ActorRef {
    ActorRef::System(SystemComponent::Bootstrap)
}

/// The grant set of `texts`; a text that does not parse is an internal error, because the texts
/// are constants of the domain.
pub(crate) fn grants_of<T: AsRef<str>>(texts: &[T]) -> Result<PermissionGrantSet, IamError> {
    let grants = texts
        .iter()
        .map(|text| PermissionGrant::parse(text.as_ref()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| IamError::Internal(Box::new(error)))?;
    Ok(PermissionGrantSet::new(grants)?)
}

/// The global assignment of a system role to a subject.
#[derive(Debug, Clone)]
pub(crate) struct SystemRoleGrant {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// The identifier of the role when it is created.
    pub role_id: RoleId,
    /// The identifier of the assignment when it is created.
    pub user_role_id: UserRoleId,
    /// The name of the role.
    pub role_name: String,
    /// The description of the role when it is created.
    pub description: &'static str,
    /// Exactly what the role grants.
    pub grants: PermissionGrantSet,
    /// Who gets the role.
    pub subject: SubjectRef,
    /// The audited action.
    pub action: &'static str,
}

/// What the audit record of a change says about it.
struct Record {
    target: AuditTarget,
    scope: Option<AssignmentScope>,
    before: Option<String>,
    after: String,
    /// The version of the entity after the change.
    version: EntityVersion,
}

/// The role as a change leaves it.
struct RoleWrite {
    role: Role,
    /// The statement that writes the role, when it changes.
    statement: Option<ChangeStatement>,
    /// The events of the role and the alerts of its holders.
    events: Vec<EventEnvelope>,
}

/// The ports of the writes.
#[derive(Debug)]
pub(crate) struct SystemRolePorts {
    pub(crate) roles: Arc<dyn RoleRepository>,
    pub(crate) user_roles: Arc<dyn UserRoleRepository>,
    pub(crate) unit_of_work: Arc<dyn IamUnitOfWork>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) uuid_generator: Arc<dyn UuidGenerator>,
}

/// The wildcards and reserved keys that the role grants.
fn privileged_keys(role: &RoleParts) -> Vec<PermissionGrant> {
    let privileged = role.grants.iter().filter(|grant| grant.is_privileged());
    privileged.cloned().collect()
}

impl SystemRolePorts {
    /// The system role named `name`, when it exists.
    pub(crate) async fn find_role(&self, name: &str) -> Result<Option<Role>, IamError> {
        let mut after = None;
        loop {
            let query = RolePageQuery {
                limit: PAGE,
                after,
                name_prefix: Some(name.to_owned()),
                kind: Some(RoleKind::System),
            };
            let page = self.roles.find_page(&query).await?;
            let Some(last) = page.last().map(|role| role.parts().id) else {
                return Ok(None);
            };
            let found = page
                .into_iter()
                .find(|role| role.parts().name.as_str() == name);
            if found.is_some() {
                return Ok(found);
            }
            after = Some(last);
        }
    }

    /// Brings the stored `role` and its assignment to the subject to what `grant` declares: the
    /// declared grants and one global assignment that never expires.
    pub(crate) async fn declare(&self, role: Role, grant: SystemRoleGrant) -> Result<(), IamError> {
        match self.held(role.parts().id, &grant.subject).await? {
            None => self.assign(Some(role), grant).await,
            Some(held) if held.parts().expires_at.is_some() => {
                self.make_permanent(role, held, grant).await
            }
            Some(_held) => self.converge(role, grant).await,
        }
    }

    /// The global assignment of the role to `subject` that is not revoked, also when it has
    /// expired: the store holds at most one.
    async fn held(
        &self,
        role_id: RoleId,
        subject: &SubjectRef,
    ) -> Result<Option<UserRole>, IamError> {
        let found = self.assignments(role_id, Some(subject), true).await?;
        Ok(found
            .into_iter()
            .find(|user_role| user_role.parts().scope == AssignmentScope::Global))
    }

    /// The assignments of the role that are not revoked, of `subject` only when it is given, and
    /// the expired ones only with `include_expired`.
    pub(crate) async fn assignments(
        &self,
        role_id: RoleId,
        subject: Option<&SubjectRef>,
        include_expired: bool,
    ) -> Result<Vec<UserRole>, IamError> {
        let now = self.clock.now();
        let mut found = Vec::new();
        let mut after = None;
        loop {
            let query = UserRolePageQuery {
                limit: PAGE,
                after,
                subject_kind: subject.map(SubjectRef::kind),
                subject_id: subject.map(|subject| subject.id().to_string()),
                role_id: Some(role_id),
                project_id: None,
                include_expired,
                now,
            };
            let page = self.user_roles.find_page(&query).await?;
            let Some(last) = page.last().map(|user_role| user_role.parts().id) else {
                return Ok(found);
            };
            found.extend(page);
            after = Some(last);
        }
    }

    /// Writes the role as `grant` declares it, when it differs from `existing`, and its global
    /// assignment to the subject, in one change.
    pub(crate) async fn assign(
        &self,
        existing: Option<Role>,
        grant: SystemRoleGrant,
    ) -> Result<(), IamError> {
        let now = self.clock.now();
        let RoleWrite {
            role,
            statement: role_statement,
            mut events,
        } = self.write_role(existing, &grant, None, now).await?;
        let mut user_role = self.assignment_of(role.parts(), &grant, now)?;
        events.extend(user_role.pull_envelopes()?);
        let parts = user_role.parts();
        let record = Record {
            target: AuditTarget::new("user_role", &parts.id.to_string())?,
            scope: Some(parts.scope),
            before: None,
            after: format!(
                "subject={} role={} scope={} version=1",
                parts.subject, parts.role_id, parts.scope
            ),
            version: EntityVersion::INITIAL,
        };
        let statements = role_statement
            .into_iter()
            .chain([ChangeStatement::SaveUserRole(Box::new(
                UserRoleStatement::insert(&user_role),
            ))])
            .collect();
        self.commit(&grant, statements, events, record).await
    }

    /// Writes the role as `grant` declares it, when it differs from `role`, and removes the expiry
    /// of `held`, its assignment to the subject, in one change. The privileged grants raise the same
    /// alert as a new assignment, because an expired one gives the subject its rights back.
    async fn make_permanent(
        &self,
        role: Role,
        mut held: UserRole,
        grant: SystemRoleGrant,
    ) -> Result<(), IamError> {
        let now = self.clock.now();
        let RoleWrite {
            role,
            statement: role_statement,
            mut events,
        } = self
            .write_role(Some(role), &grant, Some(held.parts().id), now)
            .await?;
        let expected = held.parts().version;
        let before = summary_of(held.parts());
        held.change_expiry(Some(expected), None, self.user_role_stamp(now))?;
        held.record_privileged_grants(
            role.parts().name.clone(),
            privileged_keys(role.parts()),
            self.user_role_stamp(now),
        );
        events.extend(held.pull_envelopes()?);
        let parts = held.parts();
        let record = Record {
            target: AuditTarget::new("user_role", &parts.id.to_string())?,
            scope: Some(parts.scope),
            before: Some(before),
            after: format!(
                "subject={} role={} roleVersion={} scope={} {}",
                parts.subject,
                parts.role_id,
                role.parts().version.value(),
                parts.scope,
                summary_of(parts)
            ),
            version: parts.version,
        };
        let statements = role_statement
            .into_iter()
            .chain([ChangeStatement::SaveUserRole(Box::new(
                UserRoleStatement::update(&held, expected),
            ))])
            .collect();
        self.commit(&grant, statements, events, record).await
    }

    /// Writes the grants of `role` as `grant` declares them; a role that has them already is left
    /// as it is.
    async fn converge(&self, role: Role, grant: SystemRoleGrant) -> Result<(), IamError> {
        let now = self.clock.now();
        let before = format!("version={}", role.parts().version.value());
        let RoleWrite {
            role,
            statement: Some(statement),
            events,
        } = self.write_role(Some(role), &grant, None, now).await?
        else {
            return Ok(());
        };
        let parts = role.parts();
        let record = Record {
            target: AuditTarget::new("role", &parts.id.to_string())?,
            scope: None,
            before: Some(before),
            after: format!("role={} version={}", parts.id, parts.version.value()),
            version: parts.version,
        };
        self.commit(&grant, vec![statement], events, record).await
    }

    async fn commit(
        &self,
        grant: &SystemRoleGrant,
        statements: Vec<ChangeStatement>,
        events: Vec<EventEnvelope>,
        record: Record,
    ) -> Result<(), IamError> {
        let entity_version = record.version;
        let parts = IamChangeParts {
            change_id: grant.change_id,
            effect: DecisionEffect::Affected,
            statements,
            events,
            audit: self.audit(grant.action, record)?,
            entity_version,
            idempotency: None,
        };
        self.unit_of_work
            .commit(IamChange::new(parts)?, WriteMode::Published)
            .await?;
        Ok(())
    }

    fn user_role_stamp(&self, now: SystemTime) -> UserRoleStamp {
        UserRoleStamp {
            event_id: self.uuid_generator.generate(),
            actor: actor(),
            occurred_at: now,
        }
    }

    fn role_stamp(&self, now: SystemTime) -> RoleStamp {
        RoleStamp {
            event_id: self.uuid_generator.generate(),
            actor: actor(),
            occurred_at: now,
        }
    }

    /// The role as `grant` declares it. When a stored role gains privileged grants, every active
    /// assignment of it raises the alert, except `alerted`, for which the caller does so.
    async fn write_role(
        &self,
        existing: Option<Role>,
        grant: &SystemRoleGrant,
        alerted: Option<UserRoleId>,
        now: SystemTime,
    ) -> Result<RoleWrite, IamError> {
        let added = existing.as_ref().map_or_else(Vec::new, |role| {
            added_privileged(role.parts(), &grant.grants)
        });
        let (mut role, statement) = self.role_of(existing, grant, now)?;
        let mut events = role.pull_envelopes()?;
        if !added.is_empty() {
            let mut holders = self.assignments(role.parts().id, None, false).await?;
            holders.retain(|holder| Some(holder.parts().id) != alerted);
            let stamp = AlertStamp {
                actor: &actor(),
                occurred_at: now,
            };
            let ids = self.uuid_generator.as_ref();
            events.extend(alerts(ids, holders, role.parts(), &added, &stamp)?);
        }
        Ok(RoleWrite {
            role,
            statement,
            events,
        })
    }

    /// The role as the bootstrap leaves it, with the statement that writes it, when it changes:
    /// a new system role with every grant, a role that exists with other grants replaced, or a
    /// role that exists and is complete, which needs no write.
    fn role_of(
        &self,
        existing: Option<Role>,
        grant: &SystemRoleGrant,
        now: SystemTime,
    ) -> Result<(Role, Option<ChangeStatement>), IamError> {
        let grants = grant.grants.clone();
        let Some(mut role) = existing else {
            let description = Some(grant.description.to_owned());
            let fields = RoleFields::new(grant.role_name.clone(), description)?;
            let (created, updated) = (self.role_stamp(now), self.role_stamp(now));
            let role = Role::create_system(grant.role_id, fields, grants, created, updated)?;
            let statement = RoleStatement::insert(&role, actor());
            return Ok((role, Some(ChangeStatement::SaveRole(Box::new(statement)))));
        };
        if role.parts().grants == grants {
            return Ok((role, None));
        }
        let expected = role.parts().version;
        role.replace_permissions(Some(expected), grants, self.role_stamp(now))?;
        let statement = RoleStatement::update(&role, expected, actor());
        Ok((role, Some(ChangeStatement::SaveRole(Box::new(statement)))))
    }

    /// The global assignment of the role to the subject, with the alert of its privileged grants.
    fn assignment_of(
        &self,
        role: &RoleParts,
        grant: &SystemRoleGrant,
        now: SystemTime,
    ) -> Result<UserRole, IamError> {
        let assignment = UserRoleAssignment {
            id: grant.user_role_id,
            subject: grant.subject.clone(),
            role_id: role.id,
            role_name: role.name.clone(),
            scope: AssignmentScope::Global,
            expires_at: None,
            privileged: Some(PrivilegedGrants {
                event_id: self.uuid_generator.generate(),
                keys: privileged_keys(role),
            }),
        };
        Ok(UserRole::assign(assignment, self.user_role_stamp(now))?)
    }

    /// The committed audit record of a change.
    fn audit(&self, action: &'static str, record: Record) -> Result<SecurityAuditEvent, IamError> {
        let parts = SecurityAuditEventParts {
            id: SecurityAuditEventId::from_uuid(self.uuid_generator.generate()),
            occurred_at: self.clock.now(),
            actor: actor(),
            caller_service: None,
            action: AuditAction::new(action)?,
            target: record.target,
            scope: record.scope,
            before: record
                .before
                .as_deref()
                .map(AuditSummary::new)
                .transpose()?,
            after: Some(AuditSummary::new(&record.after)?),
            idempotency_key: None,
            outcome: AuditOutcome::Committed,
            reason: None,
            policy_version: None,
            request_id: None,
        };
        Ok(SecurityAuditEvent::record(parts)?)
    }
}
