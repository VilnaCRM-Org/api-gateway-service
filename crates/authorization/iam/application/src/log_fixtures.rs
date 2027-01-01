//! Renders the captured log entries, so that a test compares a whole entry at once.

use test_support::log::LogRecorder;

/// Every recorded entry as `LEVEL [metrics ]message{ name=value}`.
pub(crate) fn entries(log: &LogRecorder) -> Vec<String> {
    log.entries()
}
