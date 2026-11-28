//! The anticorruption layer between the wire format of the User service and IAM (FR-18).
//!
//! Two envelopes are accepted, as the User service may publish either:
//!
//! - the neutral envelope `{id, type, occurredAt, data}`, with `type` one of `user.session.revoked`,
//!   `user.all_sessions_revoked`, `user.refresh_token_theft_detected` and `user.deleted`, and
//! - the Symfony Messenger `DomainEventEnvelope` `{eventClass, eventId, occurredOn, body}`, whose
//!   `eventClass` is the name of the PHP class of the event (`SessionRevokedEvent`,
//!   `AllSessionsRevokedEvent`, `RefreshTokenTheftDetectedEvent` or `UserDeletedEvent`, with or
//!   without its namespace).
//!
//! A well-formed event of another type is [`UserEventRecord::Unknown`]; a record that is neither
//! envelope, or lacks a field its type needs, is [`UserEventRecord::Undecodable`]. The reason of an
//! undecodable record is a fixed text, never a part of the payload.

mod rfc3339;

use std::time::{Duration, SystemTime};

use iam_domain::{
    ALL_SESSIONS_REVOKED, REFRESH_TOKEN_THEFT_DETECTED, SESSION_REVOKED, SessionId, USER_DELETED,
    UserEventPosition, UserEventRecord, UserRevocationEvent, UserRevocationKind,
};
use serde_json::{Map, Value};
use shared_domain::Uuid;

/// The most characters of an event type that a record of an unknown type keeps.
const MAX_TYPE_CHARACTERS: usize = 128;

/// Why a record cannot be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Undecodable {
    /// The record has no value.
    Empty,
    /// The value is not a JSON object.
    NotAnObject,
    /// The id of the event is missing or is not a UUID.
    EventId,
    /// The type of the event is missing or is not text.
    EventType,
    /// The time of the event is missing or is not an RFC 3339 time.
    OccurredAt,
    /// The data of the event is missing or is not an object.
    Data,
    /// The user of the event is missing or is not a UUID.
    UserId,
    /// The session of the event is missing or is not valid.
    SessionId,
}

impl Undecodable {
    /// The reason as it is recorded and logged.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::Empty => "the record has no value",
            Self::NotAnObject => "the value is not a JSON object",
            Self::EventId => "the event id is missing or is not a UUID",
            Self::EventType => "the event type is missing or is not text",
            Self::OccurredAt => "the event time is missing or is not an RFC 3339 time",
            Self::Data => "the event data is missing or is not an object",
            Self::UserId => "the user id is missing or is not a UUID",
            Self::SessionId => "the session id is missing or is not valid",
        }
    }
}

/// What the envelope of a record says before its type is looked at.
struct Envelope<'a> {
    id: Uuid,
    event_type: String,
    occurred_at: Option<&'a Value>,
    data: Option<&'a Value>,
}

/// Decodes the value of one record read at `position`.
pub(crate) fn decode(payload: Option<&[u8]>, position: UserEventPosition) -> UserEventRecord {
    match translate(payload) {
        Ok(Decoded::Event(event)) => UserEventRecord::Revocation { event, position },
        Ok(Decoded::Unknown {
            event_id,
            event_type,
        }) => UserEventRecord::Unknown {
            event_id,
            event_type,
            position,
        },
        Err(reason) => UserEventRecord::Undecodable {
            reason: reason.reason().to_owned(),
            position,
        },
    }
}

/// The result of reading a well-formed record.
enum Decoded {
    Event(UserRevocationEvent),
    Unknown { event_id: Uuid, event_type: String },
}

fn translate(payload: Option<&[u8]>) -> Result<Decoded, Undecodable> {
    let bytes = payload.ok_or(Undecodable::Empty)?;
    let value: Value = serde_json::from_slice(bytes).map_err(|_error| Undecodable::NotAnObject)?;
    let object = value.as_object().ok_or(Undecodable::NotAnObject)?;
    let envelope = if object.contains_key("eventClass") {
        messenger(object)?
    } else {
        neutral(object)?
    };
    let Some(kind) = known_type(&envelope.event_type) else {
        return Ok(Decoded::Unknown {
            event_id: envelope.id,
            event_type: envelope
                .event_type
                .chars()
                .take(MAX_TYPE_CHARACTERS)
                .collect(),
        });
    };
    event_of(&envelope, kind).map(Decoded::Event)
}

/// The neutral envelope `{id, type, occurredAt, data}`.
fn neutral(object: &Map<String, Value>) -> Result<Envelope<'_>, Undecodable> {
    Ok(Envelope {
        id: uuid_field(object.get("id")).ok_or(Undecodable::EventId)?,
        event_type: text_field(object.get("type")).ok_or(Undecodable::EventType)?,
        occurred_at: object.get("occurredAt"),
        data: object.get("data"),
    })
}

/// The Symfony Messenger envelope `{eventClass, eventId, occurredOn, body}`; the event type is the
/// class name without its namespace.
fn messenger(object: &Map<String, Value>) -> Result<Envelope<'_>, Undecodable> {
    let class = text_field(object.get("eventClass")).ok_or(Undecodable::EventType)?;
    let short = class.rsplit('\\').next().unwrap_or(&class).to_owned();
    Ok(Envelope {
        id: uuid_field(object.get("eventId")).ok_or(Undecodable::EventId)?,
        event_type: short,
        occurred_at: object.get("occurredOn"),
        data: object.get("body"),
    })
}

/// The kind of event that the event type names, without its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    Session,
    AllSessions,
    Theft,
    Deleted,
}

/// The kind of the dotted event name or of the class name of the User service; none for any other
/// type.
fn known_type(event_type: &str) -> Option<Known> {
    match event_type {
        SESSION_REVOKED | "SessionRevokedEvent" => Some(Known::Session),
        ALL_SESSIONS_REVOKED | "AllSessionsRevokedEvent" => Some(Known::AllSessions),
        REFRESH_TOKEN_THEFT_DETECTED | "RefreshTokenTheftDetectedEvent" => Some(Known::Theft),
        USER_DELETED | "UserDeletedEvent" => Some(Known::Deleted),
        _ => None,
    }
}

/// The event of a known type: its time, its user and, for a session event, its session.
fn event_of(envelope: &Envelope<'_>, known: Known) -> Result<UserRevocationEvent, Undecodable> {
    let occurred_at = occurred_at(envelope.occurred_at).ok_or(Undecodable::OccurredAt)?;
    let data = envelope
        .data
        .and_then(Value::as_object)
        .ok_or(Undecodable::Data)?;
    let user = uuid_field(data.get("userId")).ok_or(Undecodable::UserId)?;
    let kind = match known {
        Known::Session => UserRevocationKind::SessionRevoked {
            session: session_of(data.get("sessionId"))?,
        },
        Known::AllSessions => UserRevocationKind::AllSessionsRevoked,
        Known::Theft => UserRevocationKind::RefreshTokenTheftDetected,
        Known::Deleted => UserRevocationKind::UserDeleted,
    };
    Ok(UserRevocationEvent {
        event_id: envelope.id,
        user,
        kind,
        occurred_at,
    })
}

fn session_of(value: Option<&Value>) -> Result<SessionId, Undecodable> {
    let text = text_field(value).ok_or(Undecodable::SessionId)?;
    SessionId::new(&text).map_err(|_rejection| Undecodable::SessionId)
}

fn text_field(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn uuid_field(value: Option<&Value>) -> Option<Uuid> {
    value
        .and_then(Value::as_str)
        .and_then(|text| Uuid::parse(text).ok())
}

/// The time of an RFC 3339 text; none for any other value.
fn occurred_at(value: Option<&Value>) -> Option<SystemTime> {
    let micros = rfc3339::micros_since_epoch(value?.as_str()?)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_micros(micros))
}

#[cfg(test)]
mod tests;
