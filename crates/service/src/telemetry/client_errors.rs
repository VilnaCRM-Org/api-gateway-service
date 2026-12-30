//! What the errors of the client libraries mean: the fields `error.kind` and `error.code` of a
//! failure entry. The same file in every Rust service.

use std::error::Error;

use krafka::KrafkaError;
use shared_logging::{Classified, ErrorKind};
use sqlx::error::DatabaseError;
use tokio::time::error::Elapsed;

/// The meaning of `error`; `None` when it only wraps the one behind it or is no error of a client.
#[must_use]
pub fn classify(error: &(dyn Error + 'static)) -> Option<Classified> {
    if let Some(error) = error.downcast_ref::<sqlx::Error>() {
        return of_sqlx(error);
    }
    if let Some(error) = error.downcast_ref::<KrafkaError>() {
        return of_kafka(error);
    }
    error.is::<Elapsed>().then(|| ErrorKind::Timeout.into())
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the enum is non-exhaustive, and the other errors only wrap one that is asked next"
)]
fn of_sqlx(error: &sqlx::Error) -> Option<Classified> {
    let kind = match error {
        sqlx::Error::Database(refusal) => return Some(of_database(refusal.as_ref())),
        sqlx::Error::PoolTimedOut => ErrorKind::Timeout,
        sqlx::Error::PoolClosed | sqlx::Error::WorkerCrashed => ErrorKind::Canceled,
        sqlx::Error::Tls(_) => ErrorKind::Tls,
        sqlx::Error::RowNotFound => ErrorKind::NotFound,
        sqlx::Error::Protocol(_) | sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => {
            ErrorKind::InvalidData
        }
        sqlx::Error::Configuration(_) => ErrorKind::Configuration,
        _ => return None,
    };
    Some(kind.into())
}

/// The meaning of an SQLSTATE, the longest known start first
/// (<https://www.postgresql.org/docs/current/errcodes-appendix.html>).
const SQL_STATES: [(&str, ErrorKind); 12] = [
    ("42501", ErrorKind::PermissionDenied),
    ("57014", ErrorKind::Timeout),
    ("55P03", ErrorKind::Timeout),
    ("08", ErrorKind::ConnectionLost),
    ("22", ErrorKind::InvalidData),
    ("23", ErrorKind::Conflict),
    ("28", ErrorKind::Authentication),
    ("3D", ErrorKind::NotFound),
    ("40", ErrorKind::Conflict),
    ("42", ErrorKind::Rejected),
    ("53", ErrorKind::Overloaded),
    ("57", ErrorKind::Unavailable),
];

fn of_database(refusal: &dyn DatabaseError) -> Classified {
    let state = refusal.code().unwrap_or_default();
    let kind = SQL_STATES
        .iter()
        .find(|(start, _)| state.starts_with(start))
        .map_or(ErrorKind::Other, |(_, kind)| *kind);
    Classified {
        kind,
        code: (!state.is_empty()).then(|| state.into_owned()),
    }
}

/// The start of the message of a failed TLS handshake (`KrafkaError::Auth`, whose other messages
/// are failed SASL exchanges).
const TLS_HANDSHAKE_FAILED: &str = "TLS handshake failed";

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the enum is non-exhaustive, and the other errors only wrap one that is asked next"
)]
fn of_kafka(error: &KrafkaError) -> Option<Classified> {
    let kind = match error {
        KrafkaError::Auth { message, .. } if message.contains(TLS_HANDSHAKE_FAILED) => {
            ErrorKind::Tls
        }
        KrafkaError::Auth { .. } => ErrorKind::Authentication,
        KrafkaError::Timeout { .. } | KrafkaError::DeliveryTimeout { .. } => ErrorKind::Timeout,
        KrafkaError::Broker { code, .. } => {
            return Some(Classified {
                kind: ErrorKind::Rejected,
                code: Some(i16::from(*code).to_string()),
            });
        }
        KrafkaError::Config { .. } => ErrorKind::Configuration,
        KrafkaError::Protocol { .. } | KrafkaError::Compression { .. } => ErrorKind::InvalidData,
        _ => return None,
    };
    Some(kind.into())
}

#[cfg(test)]
mod tests;
