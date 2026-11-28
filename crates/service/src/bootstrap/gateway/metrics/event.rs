//! The fields of a metric event, collected as they were recorded.

use std::fmt::{Debug, Display, Formatter};

use tracing::field::{Field, Visit};

/// The name of the field that names the metric an event feeds.
pub(super) const METRIC_FIELD: &str = "metric";

/// The value of a numeric field, in the type it was recorded with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Reading {
    /// An unsigned integer: a count, a length or a flag.
    Unsigned(u64),
    /// A signed integer: a policy version or an offset.
    Signed(i64),
    /// A finite real number: a duration in seconds or a ratio.
    Float(f64),
}

impl Reading {
    /// The reading as an amount to add to a counter, when it is a non-negative integer.
    #[must_use]
    pub(super) fn amount(self) -> Option<u64> {
        match self {
            Self::Unsigned(value) => Some(value),
            Self::Signed(value) => u64::try_from(value).ok(),
            Self::Float(_) => None,
        }
    }

    /// The reading as a duration in seconds, never below zero; an integer converts when it fits a
    /// 32-bit integer, which holds every count of seconds a log line can carry.
    #[must_use]
    pub(super) fn seconds(self) -> Option<f64> {
        let seconds = match self {
            Self::Unsigned(value) => u32::try_from(value).ok().map(f64::from),
            Self::Signed(value) => i32::try_from(value).ok().map(f64::from),
            Self::Float(value) => Some(value),
        };
        seconds.map(|value| value.max(0.0))
    }
}

impl Display for Reading {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsigned(value) => Display::fmt(value, formatter),
            Self::Signed(value) => Display::fmt(value, formatter),
            Self::Float(value) => Display::fmt(value, formatter),
        }
    }
}

/// The fields of one event: the metric it names, its numeric fields and its text fields.
#[derive(Debug, Default)]
pub(super) struct Collected {
    metric: Option<String>,
    numbers: Vec<(&'static str, Reading)>,
    texts: Vec<(&'static str, String)>,
}

impl Collected {
    /// The metric the event names.
    #[must_use]
    pub(super) fn metric(&self) -> Option<&str> {
        self.metric.as_deref()
    }

    /// The numeric field `name`.
    #[must_use]
    pub(super) fn number(&self, name: &str) -> Option<Reading> {
        self.numbers
            .iter()
            .find(|(field, _reading)| *field == name)
            .map(|(_field, reading)| *reading)
    }

    /// The text field `name`.
    #[must_use]
    pub(super) fn text(&self, name: &str) -> Option<&str> {
        self.texts
            .iter()
            .find(|(field, _text)| *field == name)
            .map(|(_field, text)| text.as_str())
    }

    fn keep_text(&mut self, name: &'static str, text: String) {
        if name == METRIC_FIELD {
            self.metric = Some(text);
        } else {
            self.texts.push((name, text));
        }
    }
}

impl Visit for Collected {
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.numbers.push((field.name(), Reading::Unsigned(value)));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.numbers.push((field.name(), Reading::Signed(value)));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        if value.is_finite() {
            self.numbers.push((field.name(), Reading::Float(value)));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.keep_text(field.name(), value.to_owned());
    }

    /// A field recorded with `%` or `?` arrives here; the message of the event is of no use to a
    /// metric and is not copied.
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() != "message" {
            self.keep_text(field.name(), format!("{value:?}"));
        }
    }
}

#[cfg(test)]
mod tests;
