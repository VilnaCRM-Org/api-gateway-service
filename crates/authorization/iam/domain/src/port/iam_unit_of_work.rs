//! Port of the unit of work that commits an administrative change atomically.

use crate::entity::change_receipt::ChangeReceipt;
use crate::entity::iam_change::IamChange;
use crate::port::RepositoryError;
use crate::value_object::write_mode::WriteMode;

/// What became of one change of a batch: its receipt, or the reason it was refused.
pub type BatchOutcome = Result<ChangeReceipt, RepositoryError>;

/// Commits an administrative change in one transaction.
///
/// It locks the policy version and takes the next one when the change affects decisions, runs the
/// statements, writes the outbox event rows, the audit record, the change receipt and the
/// idempotency record (FR-2, FR-46, FR-47, FR-49). Either all of them become visible or none.
#[async_trait::async_trait]
pub trait IamUnitOfWork: std::fmt::Debug + Send + Sync {
    /// Commits the change and returns its receipt; `write_mode` is what the caller waits for
    /// after the commit (an implementation that waits stores the outcome on the receipt). An idempotency record of the actor's key that
    /// is older than [`IdempotencyRecord::WINDOW`](crate::IdempotencyRecord::WINDOW) at the time of
    /// the change is expired: the change replaces it.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Conflict`] when a statement does not hold,
    /// [`RepositoryError::AlreadyExists`] when the change id, an event id, the audit record id or
    /// an idempotency key of the actor that has not expired is already stored, and [`RepositoryError::Unavailable`]
    /// when the storage fails, holds unusable data or an event cannot be encoded; nothing is
    /// written then.
    async fn commit(
        &self,
        change: IamChange,
        write_mode: WriteMode,
    ) -> Result<ChangeReceipt, RepositoryError>;

    /// Commits `changes` in order and returns what became of each one.
    ///
    /// An implementation that can may commit the whole batch in one transaction, with every change
    /// in a savepoint of its own: a change that is refused for good (for example
    /// [`RepositoryError::AlreadyExists`] or [`RepositoryError::Refused`]) rolls back only itself
    /// and the next change goes on. A change that fails for a reason a retry may change
    /// ([`RepositoryError::is_retryable`]) ends the batch: it is the last outcome, the changes
    /// before it are committed and the changes after it were not tried. The default commits the
    /// changes one after the other.
    ///
    /// # Errors
    ///
    /// The error of the storage when the batch as a whole could not be committed; nothing is
    /// written then.
    async fn commit_batch(
        &self,
        changes: Vec<IamChange>,
        write_mode: WriteMode,
    ) -> Result<Vec<BatchOutcome>, RepositoryError> {
        let mut outcomes = Vec::with_capacity(changes.len());
        for change in changes {
            let outcome = self.commit(change, write_mode).await;
            let ends = outcome
                .as_ref()
                .err()
                .is_some_and(RepositoryError::is_retryable);
            outcomes.push(outcome);
            if ends {
                break;
            }
        }
        Ok(outcomes)
    }
}
