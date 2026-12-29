//! The format of a log line: one JSON object with the fields of the event flattened into it.

use std::fmt;

use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{LevelFilter, ParseError};
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Writer};
use tracing_subscriber::fmt::time::{FormatTime as _, SystemTime};
use tracing_subscriber::fmt::{FmtContext, FormattedFields};
use tracing_subscriber::registry::{LookupSpan, SpanRef};

use crate::fields::COMMON;
use crate::scrub::{REDACTED, clean};

/// The fields of a span that a line repeats on its top level, so that one filter finds every line of
/// a request.
const FROM_SPANS: [&str; 2] = ["request_id", "trace_id"];

/// The start of the fields that `tracing-log` adds to an entry of the `log` crate.
const LOG_CRATE: &str = "log.";

/// The module of an entry of the `log` crate.
const LOG_CRATE_TARGET: &str = "log.target";

/// Who writes the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The name of the service.
    pub service: &'static str,
    /// The version or the source revision of the build.
    pub release: String,
    /// The deployment environment.
    pub environment: String,
}

/// Writes every event as one line of JSON.
///
/// The spans have to be formatted as JSON too (`tracing_subscriber::fmt::format::JsonFields`). A
/// line has the innermost span as `span` and every open span, outermost first, as `spans`.
#[derive(Debug, Clone)]
pub struct JsonLines {
    identity: Identity,
    listed: &'static [&'static str],
}

impl JsonLines {
    /// The format of `identity`, which may write the fields of [`COMMON`] and those of `listed`.
    #[must_use]
    pub const fn new(identity: Identity, listed: &'static [&'static str]) -> Self {
        Self { identity, listed }
    }

    /// `value` as it is written under `name`: scrubbed, or redacted when the name is on no list.
    fn admit(&self, name: &str, value: Value) -> Value {
        if !COMMON.contains(&name) && !self.listed.contains(&name) {
            return Value::from(REDACTED);
        }
        match value {
            Value::String(text) => Value::String(clean(&text)),
            // A field of an event or a span is a single value; anything else has no known form.
            Value::Array(_) | Value::Object(_) => Value::from(REDACTED),
            other @ (Value::Null | Value::Bool(_) | Value::Number(_)) => other,
        }
    }

    /// The fields of `event`, without the ones that `tracing-log` adds.
    fn event_fields(&self, event: &Event<'_>) -> Map<String, Value> {
        let mut recorded = Recorded::default();
        event.record(&mut recorded);
        let mut target = Value::from(event.metadata().target());
        let mut line = Map::new();
        for (name, value) in recorded.0 {
            if name == LOG_CRATE_TARGET {
                target = value;
            } else if !name.starts_with(LOG_CRATE) {
                let value = self.admit(&name, value);
                line.insert(name, value);
            }
        }
        // Every line says something: an event without a message, such as a metric, says where it
        // comes from.
        line.entry("message").or_insert_with(|| target.clone());
        line.insert("target".to_owned(), target);
        line
    }

    /// The open spans, outermost first, each as its fields and its `name`.
    fn open_spans<S, N>(&self, context: &FmtContext<'_, S, N>) -> Vec<Map<String, Value>>
    where
        S: Subscriber + for<'lookup> LookupSpan<'lookup>,
        N: for<'writer> FormatFields<'writer> + 'static,
    {
        context
            .event_scope()
            .into_iter()
            .flat_map(tracing_subscriber::registry::Scope::from_root)
            .map(|span| self.span_fields::<S, N>(&span))
            .collect()
    }

    fn span_fields<S, N>(&self, span: &SpanRef<'_, S>) -> Map<String, Value>
    where
        S: for<'lookup> LookupSpan<'lookup>,
        N: 'static,
    {
        let written = span
            .extensions()
            .get::<FormattedFields<N>>()
            .and_then(|fields| serde_json::from_str::<Map<String, Value>>(fields).ok())
            .unwrap_or_default();
        let mut fields: Map<String, Value> = written
            .into_iter()
            .map(|(name, value)| {
                let value = self.admit(&name, value);
                (name, value)
            })
            .collect();
        fields.insert("name".to_owned(), Value::from(span.name()));
        fields
    }
}

#[derive(Default)]
struct Recorded(Map<String, Value>);

impl Recorded {
    fn insert(&mut self, field: &Field, value: Value) {
        self.0.insert(field.name().to_owned(), value);
    }
}

impl Visit for Recorded {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert(field, Value::from(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field, Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, Value::from(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.insert(field, Value::from(value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert(field, Value::from(format!("{value:?}")));
    }
}

impl<S, N> FormatEvent<S, N> for JsonLines
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        context: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut line = self.event_fields(event);
        let spans = self.open_spans(context);
        for name in FROM_SPANS {
            if let Some(value) = spans.iter().rev().find_map(|span| span.get(name)) {
                line.insert(name.to_owned(), value.clone());
            }
        }
        let identity = &self.identity;
        let fixed = [
            ("timestamp", now()),
            ("level", event.metadata().level().to_string()),
            ("service", identity.service.to_owned()),
            ("release", identity.release.clone()),
            ("environment", identity.environment.clone()),
        ];
        line.extend(fixed.map(|(name, value)| (name.to_owned(), Value::from(value))));
        if let Some(innermost) = spans.last() {
            line.insert("span".to_owned(), Value::Object(innermost.clone()));
            line.insert("spans".to_owned(), spans.into());
        }
        writeln!(writer, "{}", Value::Object(line))
    }
}

/// The time in the form of RFC 3339; empty when the clock cannot be written, which never happens.
fn now() -> String {
    let mut text = String::new();
    let _written = SystemTime.format_time(&mut Writer::new(&mut text));
    text
}

/// The directives do not fit the environment.
#[derive(Debug)]
pub enum InvalidDirectives {
    /// They cannot be read.
    Unreadable(ParseError),
    /// They switch on `debug` or `trace`, which print what a request holds.
    TooVerbose,
}

impl fmt::Display for InvalidDirectives {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unreadable(_) => "must be a list of `tracing` filter directives",
            Self::TooVerbose => "must not switch on `debug` or `trace` outside development",
        })
    }
}

impl std::error::Error for InvalidDirectives {}

/// The filter of `directives` (`tracing_subscriber::EnvFilter`). `development` alone admits `debug`
/// and `trace`.
///
/// # Errors
///
/// Returns [`InvalidDirectives`] when they cannot be read or are too verbose.
pub fn level_filter(directives: &str, development: bool) -> Result<EnvFilter, InvalidDirectives> {
    let filter = EnvFilter::try_new(directives).map_err(InvalidDirectives::Unreadable)?;
    let verbose = filter
        .max_level_hint()
        .is_none_or(|most| most > LevelFilter::INFO);
    if verbose && !development {
        return Err(InvalidDirectives::TooVerbose);
    }
    Ok(filter)
}

#[cfg(test)]
mod tests;
