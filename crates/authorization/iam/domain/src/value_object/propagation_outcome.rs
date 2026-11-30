//! What a write learned about the publication of its policy version (FR-75).

use crate::sync_fence::{FenceOutcome, FenceStatus};

/// The stored status of a version that Kafka acknowledged.
pub const STATUS_PUBLISHED: &str = "published";

/// The stored status of a committed write whose version was not acknowledged in time.
pub const STATUS_COMMITTED_PENDING: &str = "committed_pending_propagation";

/// The stored status of a write that every gateway pod acknowledged.
pub const STATUS_PROPAGATED_COMPLETE: &str = "propagated_complete";

/// The stored status of a write whose Sync-Fence bound passed with a pod that did not answer.
pub const STATUS_PROPAGATED_BOUNDED: &str = "propagated_bounded";

/// The outcome of waiting for the publication of the policy version of a write.
///
/// A write that does not affect decisions waits for nothing and has no outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropagationOutcome {
    /// The relay stored the Kafka acknowledgement of the version's `__head` row at `offset`.
    Published {
        /// The offset of the `__head` record in its partition.
        offset: i64,
    },
    /// The change is committed, and its version was not acknowledged within the wait.
    CommittedPending,
    /// The version was published at `offset` and Sync-Fence then waited for the gateway pods.
    Propagated {
        /// The offset of the `__head` record in its partition.
        offset: i64,
        /// How the fence ended and how many pods acknowledged or timed out.
        fence: FenceOutcome,
    },
}

impl PropagationOutcome {
    /// The status text that the receipt stores.
    #[must_use]
    pub const fn status(self) -> &'static str {
        match self {
            Self::Published { .. } => STATUS_PUBLISHED,
            Self::CommittedPending => STATUS_COMMITTED_PENDING,
            Self::Propagated { fence, .. } => match fence.status() {
                FenceStatus::Complete => STATUS_PROPAGATED_COMPLETE,
                FenceStatus::Bounded => STATUS_PROPAGATED_BOUNDED,
            },
        }
    }

    /// The offset of the version's `__head` record, when the version was published.
    #[must_use]
    pub const fn offset(self) -> Option<i64> {
        match self {
            Self::Published { offset } | Self::Propagated { offset, .. } => Some(offset),
            Self::CommittedPending => None,
        }
    }

    /// The fence counts of a propagated outcome: the pods that acknowledged and the pods that
    /// timed out; none for an outcome that was not fenced.
    #[must_use]
    pub const fn pods(self) -> Option<(u32, u32)> {
        match self {
            Self::Propagated { fence, .. } => Some((fence.acknowledged(), fence.timed_out())),
            Self::Published { .. } | Self::CommittedPending => None,
        }
    }

    /// How Sync-Fence ended, for an outcome that was fenced; none for one that was not.
    #[must_use]
    pub const fn fence(self) -> Option<FenceOutcome> {
        match self {
            Self::Propagated { fence, .. } => Some(fence),
            Self::Published { .. } | Self::CommittedPending => None,
        }
    }

    /// Rebuilds an outcome from its stored status and offset; none for an unknown status, a
    /// published status without an offset, and a propagated status (use
    /// [`Self::restore_with_pods`]).
    #[must_use]
    pub fn restore(status: &str, offset: Option<i64>) -> Option<Self> {
        Self::restore_with_pods(status, offset, None)
    }

    /// Rebuilds an outcome from its stored status, offset and pod counts (acknowledged, timed
    /// out); none for an unknown status, a status without the columns it needs, or counts that
    /// contradict the status.
    #[must_use]
    pub fn restore_with_pods(
        status: &str,
        offset: Option<i64>,
        pods: Option<(u32, u32)>,
    ) -> Option<Self> {
        match (status, offset, pods) {
            (STATUS_PUBLISHED, Some(offset), _) => Some(Self::Published { offset }),
            (STATUS_COMMITTED_PENDING, _, _) => Some(Self::CommittedPending),
            (STATUS_PROPAGATED_COMPLETE, Some(offset), Some((acknowledged, 0))) => {
                Some(Self::Propagated {
                    offset,
                    fence: FenceOutcome::new(acknowledged, 0),
                })
            }
            (STATUS_PROPAGATED_BOUNDED, Some(offset), Some((acknowledged, timed_out)))
                if timed_out > 0 =>
            {
                Some(Self::Propagated {
                    offset,
                    fence: FenceOutcome::new(acknowledged, timed_out),
                })
            }
            _ => None,
        }
    }

    /// Whether the version reached Kafka.
    #[must_use]
    pub const fn is_published(self) -> bool {
        matches!(self, Self::Published { .. } | Self::Propagated { .. })
    }
}

#[cfg(test)]
mod tests;
