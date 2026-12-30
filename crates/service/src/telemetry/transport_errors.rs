//! What the errors of the libraries that only this service uses mean: Valkey, HTTP and TLS.

use std::error::Error;
use std::sync::Arc;

use redis::RedisError;
use shared_logging::{Classified, ErrorKind};

/// The code that Valkey answers to a connection that did not log in.
const NOT_LOGGED_IN: &str = "NOAUTH";

/// The meaning of `error`; `None` when it only wraps the one behind it or is no error of a client.
#[must_use]
pub fn classify(error: &(dyn Error + 'static)) -> Option<Classified> {
    if let Some(error) = error.downcast_ref::<RedisError>() {
        return Some(of_valkey(error));
    }
    // The callers that wait for one connection share its error.
    if let Some(error) = error.downcast_ref::<Arc<RedisError>>() {
        return Some(of_valkey(error));
    }
    if let Some(error) = error.downcast_ref::<hyper::Error>() {
        return of_http(error).map(Into::into);
    }
    error.is::<rustls::Error>().then(|| ErrorKind::Tls.into())
}

fn of_valkey(error: &RedisError) -> Classified {
    Classified {
        kind: valkey_kind(error),
        code: error.code().map(str::to_owned),
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the enum is non-exhaustive, and the text of any other error says what it is"
)]
fn valkey_kind(error: &RedisError) -> ErrorKind {
    if error.is_timeout() {
        return ErrorKind::Timeout;
    }
    if error.is_connection_refusal() {
        return ErrorKind::ConnectionRefused;
    }
    if error.is_connection_dropped() {
        return ErrorKind::ConnectionLost;
    }
    match error.kind() {
        redis::ErrorKind::AuthenticationFailed => ErrorKind::Authentication,
        redis::ErrorKind::InvalidClientConfig => ErrorKind::Configuration,
        redis::ErrorKind::Parse | redis::ErrorKind::UnexpectedReturnType => ErrorKind::InvalidData,
        redis::ErrorKind::Io => ErrorKind::Unavailable,
        _ if error.code() == Some(NOT_LOGGED_IN) => ErrorKind::Authentication,
        redis::ErrorKind::Server(_) => ErrorKind::Rejected,
        _ => ErrorKind::Other,
    }
}

fn of_http(error: &hyper::Error) -> Option<ErrorKind> {
    if error.is_timeout() {
        Some(ErrorKind::Timeout)
    } else if error.is_parse() {
        Some(ErrorKind::InvalidData)
    } else if error.is_canceled() {
        Some(ErrorKind::Canceled)
    } else if error.is_closed() || error.is_incomplete_message() {
        Some(ErrorKind::ConnectionLost)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
