//! How long an administrative write waits before it returns (FR-75).

/// What a write waits for before it returns.
///
/// `Published` returns once the relay's Kafka acknowledgement of the policy version is stored;
/// `Propagated` additionally waits for the gateway pods through Sync-Fence (Story 13.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WriteMode {
    /// Wait for the Kafka acknowledgement of the version (the default).
    #[default]
    Published,
    /// Wait for the gateway pods to apply the version.
    Propagated,
}

impl WriteMode {
    /// The default mode of a write: `Propagated` when it removes a right, so that no revocation
    /// returns while a gateway pod can still allow the removed right (FR-75), `Published` for any
    /// other write. A mode the request names wins over this default.
    #[must_use]
    pub const fn revoking(removes_a_right: bool) -> Self {
        if removes_a_right {
            Self::Propagated
        } else {
            Self::Published
        }
    }

    /// The lower-case name of the mode, as the `Prefer` header writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Published => "published",
            Self::Propagated => "propagated",
        }
    }

    /// The mode that a lower-case name stands for, none for any other text.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "published" => Some(Self::Published),
            "propagated" => Some(Self::Propagated),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
