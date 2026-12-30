//! The wrapper of a value that no log line, error text or response may show.

use std::fmt;

use crate::scrub::REDACTED;

/// A value that is never printed: `Debug` writes `[REDACTED]`, and there is no `Display` and no
/// serialisation, so a format string or a serialised structure that holds one does not compile.
///
/// ```compile_fail
/// println!("{}", shared_logging::Sensitive::new("hunter2"));
/// ```
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Sensitive<T>(T);

impl<T> Sensitive<T> {
    /// Wraps `value`.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// The value, for the one call that needs it.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Sensitive<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

impl<T> From<T> for Sensitive<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

#[cfg(test)]
mod tests;
