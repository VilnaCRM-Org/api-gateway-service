//! Applies a polled batch of User service events in one transaction (NFR-19).
//!
//! A commit of its own for every event costs 10 to 25 ms (up to 70 ms under load), which puts a
//! burst of about 25 events per second beyond the budget of NFR-19. The batch builds the change of
//! each event first, in log order, and hands them to `IamUnitOfWork::commit_batch`: one
//! transaction, a savepoint per event, the policy versions taken in log order, and the
//! idempotency record of each event in the same transaction as its revocation. An event that is
//! refused for good rolls back only itself; the first failure that a retry may change ends the
//! batch, and the events before it are committed.
//!
//! The session revocations and cut-offs of one user share a batch: their changes read no state of
//! the user, and their writes apply in log order (a revoked session is kept once, a cut-off only
//! moves forward). A `user.deleted` event is a barrier: it reads the assignments of its user
//! before anything of the batch is committed, so it ends the batch, without an error, when an
//! earlier event of the batch is about its user, and so does any event about a user that an
//! earlier event of the batch deletes; the event is built after that commit, in the next batch.
//! The roles that the deletions read are read once per batch.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Debug;
use std::time::SystemTime;

use iam_domain::{
    BatchOutcome, IamChange, PolicyVersion, PrunePolicy, RepositoryError, UserRevocationKind,
    WriteMode,
};

use super::{
    ApplyUserRevocationEventCommand, ApplyUserRevocationEventCommandHandler, RoleNames,
    log_redelivered,
};
use crate::error::IamError;

/// What became of one event of a batch: the policy version it produced, none for a redelivered
/// event, which changes nothing, or the error that refused it.
pub type EventApplied = Result<Option<PolicyVersion>, IamError>;

/// Applies the events of a polled batch.
///
/// The outcomes come in the order of the commands and stop after the first error that a retry may
/// change ([`IamError::is_refusal`] is false): the events after it were not tried, and the events
/// before it are applied. They also stop, with no error, before the first deletion of a user that
/// an earlier event of the batch is about, and before the first event about a user that an earlier
/// event of the batch deletes; the caller applies the events that were left out in a
/// batch of their own. An event that is refused for good is an outcome like any other and
/// the batch goes on behind it.
#[async_trait::async_trait]
pub trait UserRevocationApplier: Debug + Send + Sync {
    /// Applies `commands` in order and reports one outcome per event tried.
    async fn apply_batch(
        &self,
        commands: Vec<ApplyUserRevocationEventCommand>,
    ) -> Vec<EventApplied>;
}

/// What the plan of a batch holds for one command.
enum Slot {
    /// Its change is among the changes that are committed; its outcome is the next one that the
    /// commit reports.
    Committing,
    /// Its change could not be built.
    Failed(IamError),
}

/// The slots of the commands and the changes that the commit takes, in the same order.
struct Plan {
    slots: Vec<Slot>,
    changes: Vec<IamChange>,
}

/// Builds, commits and settles the changes of `commands`.
async fn apply_events(
    handler: &ApplyUserRevocationEventCommandHandler,
    commands: Vec<ApplyUserRevocationEventCommand>,
) -> Vec<EventApplied> {
    if commands.is_empty() {
        return Vec::new();
    }
    let policy = match handler.prune_policy().await {
        Ok(policy) => policy,
        Err(error) => return vec![Err(error)],
    };
    let plan = plan(handler, commands, policy, handler.ports.clock.now()).await;
    let outcomes = commit_all(handler, plan.changes).await;
    settle_all(plan.slots, outcomes)
}

/// The change of every command in order; the first failure that a retry may change ends the plan,
/// since the events behind it must wait for it. So does a deletion of a user that an earlier event
/// of the plan is about, and any event about a user that an earlier event of the plan deletes: the
/// earlier change is not committed yet, so the assignments that the deletion reads, or the state
/// that the event after a deletion meets, would be stale. A refused event still counts as an event
/// about its user, since the events of a user stay ordered against each other.
async fn plan(
    handler: &ApplyUserRevocationEventCommandHandler,
    commands: Vec<ApplyUserRevocationEventCommand>,
    policy: PrunePolicy,
    now: SystemTime,
) -> Plan {
    let mut plan = Plan {
        slots: Vec::with_capacity(commands.len()),
        changes: Vec::with_capacity(commands.len()),
    };
    // Whether the plan deletes each user that it is about.
    let mut users = HashMap::new();
    let mut names = RoleNames::default();
    for command in commands {
        let deletion = matches!(command.event.kind, UserRevocationKind::UserDeleted);
        match users.entry(command.event.user) {
            Entry::Occupied(seen) if deletion || *seen.get() => break,
            Entry::Occupied(_) => {}
            Entry::Vacant(user) => {
                user.insert(deletion);
            }
        }
        match handler.change_of(command, policy, now, &mut names).await {
            Ok(change) => {
                plan.slots.push(Slot::Committing);
                plan.changes.push(change);
            }
            Err(error) => {
                let ends = !error.is_refusal();
                plan.slots.push(Slot::Failed(error));
                if ends {
                    break;
                }
            }
        }
    }
    plan
}

/// Commits the changes in one transaction. A transaction that could not begin or commit leaves
/// nothing applied, which a retry may change: it is the outcome of the first change.
async fn commit_all(
    handler: &ApplyUserRevocationEventCommandHandler,
    changes: Vec<IamChange>,
) -> Vec<BatchOutcome> {
    if changes.is_empty() {
        return Vec::new();
    }
    match handler
        .ports
        .unit_of_work
        .commit_batch(changes, WriteMode::Published)
        .await
    {
        Ok(outcomes) => outcomes,
        Err(error) => vec![Err(RepositoryError::Unavailable(Box::new(error)))],
    }
}

/// The outcome of every slot in order, up to and including the first error that a retry may
/// change.
fn settle_all(slots: Vec<Slot>, outcomes: Vec<BatchOutcome>) -> Vec<EventApplied> {
    let mut outcomes = outcomes.into_iter();
    let mut settled = Vec::with_capacity(slots.len());
    for slot in slots {
        let applied = match slot {
            Slot::Failed(error) => Err(error),
            Slot::Committing => match outcomes.next() {
                Some(outcome) => settle(outcome),
                None => break,
            },
        };
        let ends = applied
            .as_ref()
            .err()
            .is_some_and(|error| !error.is_refusal());
        settled.push(applied);
        if ends {
            break;
        }
    }
    settled
}

/// The result of one event: a redelivered one is applied already and leaves no policy version.
fn settle(outcome: BatchOutcome) -> EventApplied {
    match outcome {
        Ok(receipt) => Ok(receipt.policy_version()),
        Err(RepositoryError::AlreadyExists) => {
            log_redelivered();
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

#[async_trait::async_trait]
impl UserRevocationApplier for ApplyUserRevocationEventCommandHandler {
    async fn apply_batch(
        &self,
        commands: Vec<ApplyUserRevocationEventCommand>,
    ) -> Vec<EventApplied> {
        apply_events(self, commands).await
    }
}

#[cfg(test)]
mod tests;
