//! The log gate: what a log statement may hold, and which causes may not be dropped.
//!
//! The format of `shared_logging` hides unknown fields and scrubs every text at run time. This gate
//! refuses the code that would need it: Debug output, raw errors, fields nobody reviewed, values
//! inside messages, errors that vanish on the way to a port, and debug levels in the values of a
//! deployment. It reads tokens, not types, so it needs no compilation.

mod causes;
mod files;
mod names;
mod output;
mod secrets;
mod source;
mod statement;
mod values;

use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Why the gate could not produce a verdict.
#[derive(Debug, Error)]
pub(crate) enum Failure {
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("cannot read the tokens of {}: {source}", path.display())]
    Tokens {
        path: PathBuf,
        source: proc_macro2::LexError,
    },
    #[error("{} has no list `{name}` of field names", path.display())]
    NoList { path: PathBuf, name: &'static str },
}

/// The verdict of a run and the text that explains it.
#[derive(Debug)]
pub(crate) struct Outcome {
    /// No rule is broken.
    pub(crate) clean: bool,
    /// The lines to print, without a trailing newline.
    pub(crate) report: String,
}

/// One broken rule.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Finding {
    pub(crate) line: usize,
    pub(crate) rule: Rule,
    /// What the rule is about: a field, a macro or a call.
    pub(crate) subject: String,
}

impl Finding {
    fn new<S: Into<String>>(line: usize, rule: Rule, subject: S) -> Self {
        Self {
            line,
            rule,
            subject: subject.into(),
        }
    }
}

/// The rules of the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rule {
    /// A value is written with `Debug`.
    DebugValue,
    /// An error is written outside `log_failure!`.
    RawError,
    /// An `ERROR` entry is written outside `log_failure!`.
    ErrorLevel,
    /// A field is on no list.
    UnknownField,
    /// The message holds a value.
    MessageValue,
    /// A field takes personal data, a credential or a part of a request.
    PersonalValue,
    /// `#[instrument]` records the arguments or the result of a function.
    Instrument,
    /// A log macro is imported under another name.
    Renamed,
    /// A derived `Debug` shows a credential or personal data.
    ReadableSecret,
    /// A text goes to the standard output or error without the log layer.
    DirectOutput,
    /// The cause of a failed call is dropped.
    LostCause,
    /// A deployment switches on `debug` or `trace`.
    DebugLevel,
}

impl Rule {
    /// The rule in the words of the report.
    const fn text(self) -> &'static str {
        match self {
            Self::DebugValue => {
                "a Debug value can hold anything: log a listed field with a plain or `%` value"
            }
            Self::RawError => "log an error only through log_failure!, which scrubs its chain",
            Self::ErrorLevel => {
                "write an ERROR entry through log_failure!, so that it names operation, dependency and error.kind"
            }
            Self::UnknownField => {
                "the field is on no list: review it and add it to telemetry/fields.rs of the service"
            }
            Self::MessageValue => {
                "a message is a literal, a constant or a &'static str: put the value into a listed field"
            }
            Self::PersonalValue => {
                "the value goes by the name of personal data, of a credential or of a part of a request: do not log it"
            }
            Self::Instrument => {
                "#[instrument] logs arguments and results: write skip_all and listed fields, never ret or err"
            }
            Self::Renamed => "keep the name of a log macro, or this gate does not see its calls",
            Self::ReadableSecret => {
                "derived Debug output shows this field: wrap its type in shared_logging::Sensitive, or say why above it: // log-policy: <reason>"
            }
            Self::DirectOutput => {
                "write through a log macro: only the log layer lists the fields and scrubs the texts"
            }
            Self::LostCause => {
                "the cause is dropped: log it with log_failure!, pass it on, or say why above the call: // log-policy: <reason>"
            }
            Self::DebugLevel => "debug and trace are refused outside development",
        }
    }
}

/// Checks the sources and the deployment values below `root`.
pub(crate) fn run(root: &Path) -> Result<Outcome, Failure> {
    let fields = files::fields(root)?;
    let sources = files::sources(root)?;
    let mut lines = Vec::new();
    for path in &sources {
        let text = files::read(path)?;
        let scope = files::scope(root, path);
        let found = source::check(&text, &fields, scope.loses_causes).map_err(|source| {
            Failure::Tokens {
                path: scope.name.clone().into(),
                source,
            }
        })?;
        lines.extend(render(&scope.name, &found));
    }
    let values = files::values(root)?;
    for path in &values {
        let found = files::debug_levels(&files::read(path)?);
        lines.extend(render(&files::scope(root, path).name, &found));
    }
    Ok(outcome(sources.len(), values.len(), lines))
}

fn render(name: &str, found: &[Finding]) -> Vec<String> {
    found
        .iter()
        .map(|finding| {
            format!(
                "{name}:{}: `{}`: {}",
                finding.line,
                finding.subject,
                finding.rule.text()
            )
        })
        .collect()
}

fn outcome(sources: usize, values: usize, mut lines: Vec<String>) -> Outcome {
    let clean = lines.is_empty();
    let verdict = if clean {
        "log policy: ok".to_owned()
    } else {
        format!("log policy: {} violation(s)", lines.len())
    };
    lines.push(format!(
        "{verdict} ({sources} source files, {values} values files)"
    ));
    Outcome {
        clean,
        report: lines.join("\n"),
    }
}

#[cfg(test)]
mod tests;
