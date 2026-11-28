//! The write mode that the current request asked for (FR-75).
//!
//! The REST extractors of the `Prefer: wait=` header and the GraphQL `consistency` input record the
//! mode of the request here, and the [`PublishingUnitOfWork`](crate::PublishingUnitOfWork) reads it
//! when the write commits, so that no command has to carry the mode. The record lives in a task
//! local that the HTTP stack opens once per request ([`scoped`]); outside such a scope nothing is
//! recorded and every write is `published`.

use std::cell::Cell;
use std::future::Future;

use iam_domain::WriteMode;

tokio::task_local! {
    static REQUESTED: Cell<Option<WriteMode>>;
}

/// Runs `future` with a fresh record of the requested mode.
pub async fn scoped<F: Future>(future: F) -> F::Output {
    REQUESTED.scope(Cell::new(None), future).await
}

/// Records what the request names: the mode, or none when it names none (which clears what an
/// earlier operation of the same request recorded).
pub fn record(mode: Option<WriteMode>) {
    // Outside a scope there is nothing to record into, and every write stays `published`.
    REQUESTED.try_with(|cell| cell.set(mode)).unwrap_or(());
}

/// Records `mode` as the default of a write that has one, unless the request named a mode.
pub fn record_default(mode: WriteMode) {
    REQUESTED
        .try_with(|cell| {
            if cell.get().is_none() {
                cell.set(Some(mode));
            }
        })
        .unwrap_or(());
}

/// The mode the current request asked for or defaulted to, none outside a scope and when none was
/// named.
#[must_use]
pub fn requested() -> Option<WriteMode> {
    REQUESTED.try_with(Cell::get).ok().flatten()
}

#[cfg(test)]
mod tests;
