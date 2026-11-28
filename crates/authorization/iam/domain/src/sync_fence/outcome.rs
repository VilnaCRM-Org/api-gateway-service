//! What a fenced write learned from the gateway pods.

/// How a fenced write ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FenceStatus {
    /// Every polled pod answered.
    Complete,
    /// The bound passed with a pod that did not answer.
    Bounded,
}

impl FenceStatus {
    /// The lower-case word of the `Iam-Propagation` header.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Bounded => "bounded",
        }
    }
}

/// The status of a fence and the pod counts behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FenceOutcome {
    status: FenceStatus,
    acknowledged: u32,
    timed_out: u32,
}

impl FenceOutcome {
    /// An outcome with the pods that acknowledged and the pods that did not answer in time; the
    /// status is `Complete` exactly when no pod timed out.
    #[must_use]
    pub const fn new(acknowledged: u32, timed_out: u32) -> Self {
        Self {
            status: if timed_out == 0 {
                FenceStatus::Complete
            } else {
                FenceStatus::Bounded
            },
            acknowledged,
            timed_out,
        }
    }

    /// Whether every pod answered.
    #[must_use]
    pub const fn status(self) -> FenceStatus {
        self.status
    }

    /// The number of pods that acknowledged, the ones counted without a poll included.
    #[must_use]
    pub const fn acknowledged(self) -> u32 {
        self.acknowledged
    }

    /// The number of pods that did not answer in time.
    #[must_use]
    pub const fn timed_out(self) -> u32 {
        self.timed_out
    }
}
