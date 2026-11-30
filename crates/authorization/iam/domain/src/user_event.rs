//! The events of the User service that revoke access (FR-18), as `iam-control` consumes them from
//! `user.events.v1`, and what the source of the topic hands over for each record it reads.
//!
//! Nothing of the wire format of the User service lives here: the source translates its records
//! into these types, and a record it cannot translate is reported as such.

use std::time::{Duration, SystemTime};

use shared_domain::Uuid;

use crate::value_object::session_id::SessionId;

/// The type of the event that revokes one session.
pub const SESSION_REVOKED: &str = "user.session.revoked";

/// The type of the event that revokes every session of a user.
pub const ALL_SESSIONS_REVOKED: &str = "user.all_sessions_revoked";

/// The type of the event that reports a stolen refresh token of a user.
pub const REFRESH_TOKEN_THEFT_DETECTED: &str = "user.refresh_token_theft_detected";

/// The type of the event that reports a deleted user.
pub const USER_DELETED: &str = "user.deleted";

/// Where a record lies on the topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEventPosition {
    /// The topic it was read from.
    pub topic: String,
    /// The partition it was read from.
    pub partition: i32,
    /// Its offset in the partition.
    pub offset: i64,
}

/// What a User service event says happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserRevocationKind {
    /// One session of the user ended (`user.session.revoked`).
    SessionRevoked {
        /// The ended session.
        session: SessionId,
    },
    /// Every session of the user ended (`user.all_sessions_revoked`).
    AllSessionsRevoked,
    /// A refresh token of the user was replayed (`user.refresh_token_theft_detected`).
    RefreshTokenTheftDetected,
    /// The user was deleted (`user.deleted`).
    UserDeleted,
}

impl UserRevocationKind {
    /// The event type as the User service names it.
    #[must_use]
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::SessionRevoked { .. } => SESSION_REVOKED,
            Self::AllSessionsRevoked => ALL_SESSIONS_REVOKED,
            Self::RefreshTokenTheftDetected => REFRESH_TOKEN_THEFT_DETECTED,
            Self::UserDeleted => USER_DELETED,
        }
    }
}

/// One revocation that the User service reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRevocationEvent {
    /// The id of the event, unique per event; the key of the idempotency record.
    pub event_id: Uuid,
    /// The user the event is about.
    pub user: Uuid,
    /// What happened.
    pub kind: UserRevocationKind,
    /// When it happened on the clock of the User service pod that reported it.
    pub occurred_at: SystemTime,
}

impl UserRevocationEvent {
    /// The instant at or before which tokens of the user are refused when the event cuts them off:
    /// the time of the event plus `skew`, because the clocks of the User service pods may differ
    /// from this one by that much; `None` when the instant cannot be represented.
    #[must_use]
    pub fn cutoff_at(&self, skew: Duration) -> Option<SystemTime> {
        self.occurred_at.checked_add(skew)
    }
}

/// What the source read from one record of the topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserEventRecord {
    /// A revocation the consumer applies.
    Revocation {
        /// The decoded event.
        event: UserRevocationEvent,
        /// Where the record lies.
        position: UserEventPosition,
    },
    /// A well-formed event of a type that IAM does not act on; it is recorded as `ignored`.
    Unknown {
        /// The id of the event.
        event_id: Uuid,
        /// The type as received.
        event_type: String,
        /// Where the record lies.
        position: UserEventPosition,
    },
    /// A record that cannot be decoded; it is recorded as `dead_letter` and skipped.
    Undecodable {
        /// Why it could not be decoded; never a credential or a part of the payload.
        reason: String,
        /// Where the record lies.
        position: UserEventPosition,
    },
}

impl UserEventRecord {
    /// Where the record lies.
    #[must_use]
    pub const fn position(&self) -> &UserEventPosition {
        match self {
            Self::Revocation { position, .. }
            | Self::Unknown { position, .. }
            | Self::Undecodable { position, .. } => position,
        }
    }
}

#[cfg(test)]
mod tests;
