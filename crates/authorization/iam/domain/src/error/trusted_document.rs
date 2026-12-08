//! Errors of the trusted documents (ADR 0034, Epic 7).

/// A value that breaks an invariant of a trusted document; each violation names its property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidTrustedDocument {
    /// The hash is not 64 lower-case hexadecimal characters.
    #[error("This value must be 64 lower-case hexadecimal characters.")]
    HashFormat,
    /// The client name is empty or longer than 64 characters.
    #[error("This value must contain between 1 and 64 characters.")]
    ClientNameLength,
    /// The client name holds a character other than `a` to `z`, `0` to `9` and `-`.
    #[error("This value must contain only lower-case letters, digits and hyphens.")]
    ClientNamePattern,
    /// The document is larger than 64 KiB.
    #[error("This value must contain at most 65536 bytes.")]
    DocumentLength,
    /// The hash is not the sha256 of the document.
    #[error("This value must be the sha256 of the document.")]
    HashMismatch,
}

impl InvalidTrustedDocument {
    /// The property that carries the invalid value.
    #[must_use]
    pub const fn property_path(self) -> &'static str {
        match self {
            Self::HashFormat | Self::HashMismatch => "hash",
            Self::ClientNameLength | Self::ClientNamePattern => "clientName",
            Self::DocumentLength => "document",
        }
    }

    /// The machine-readable violation code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::HashFormat | Self::ClientNamePattern => "format",
            Self::ClientNameLength | Self::DocumentLength => "length",
            Self::HashMismatch => "hash_mismatch",
        }
    }
}

#[cfg(test)]
mod tests;
