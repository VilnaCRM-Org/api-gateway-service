//! The entry of a panic.

use std::panic::PanicHookInfo;

use crate::failure::{Dependency, DependencyFailure, ErrorKind};
use crate::log_failure;
use crate::scrub::clean;

/// The start of the messages of the standard library that go on with a value.
const KNOWN_STARTS: [&str; 3] = [
    "called `Result::unwrap()` on an `Err` value",
    "index out of bounds",
    "range end index",
];

/// Stands for a message that was put together from values: a value can be anything, a name too.
const FORMATTED: &str = "a message with values, which is not logged";

/// What may be said about the `payload` of a panic: the whole text when it stands in the code, else
/// its known start. Any other text may hold the value that caused the panic.
#[must_use]
pub fn message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        return clean(text);
    }
    payload
        .downcast_ref::<String>()
        .and_then(|text| KNOWN_STARTS.iter().find(|start| text.starts_with(**start)))
        .map_or_else(|| FORMATTED.to_owned(), |start| (*start).to_owned())
}

/// Writes the entry `panic`. The hook runs on the panicking thread, so the entry is written inside
/// the span of the request and carries its request id.
fn log_panic(info: &PanicHookInfo<'_>) {
    let location = info.location().map(ToString::to_string);
    let text = message(info.payload());
    let failure =
        DependencyFailure::of_kind("process.panic", Dependency::Process, ErrorKind::Panic);
    log_failure!(ERROR, failure, "panic"; panic = text, panic.location = location);
}

/// Installs the hook that writes a panic as a log entry in place of the text on standard error.
pub fn install_hook() {
    std::panic::set_hook(Box::new(log_panic));
}

#[cfg(test)]
mod tests;
