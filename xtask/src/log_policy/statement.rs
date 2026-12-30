//! One log statement: its fields, its message and its level, read from the tokens of the macro.

use std::collections::BTreeSet;

use proc_macro2::{Delimiter, Literal, TokenStream, TokenTree};

use super::names::{Names, Origin, is_constant_path};
use super::values::{
    any_name, holes, is_a_copy, names_an_error, names_client_data, names_personal_data,
};
use super::{Finding, Rule};

/// The macros that write an entry.
const EVENTS: [&str; 6] = ["trace", "debug", "info", "warn", "error", "event"];

/// The macros that open a span: the first text is its name.
const SPANS: [&str; 6] = [
    "span",
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
];

/// The macro that may log an error.
const FAILURE: &str = "log_failure";

/// The field that holds the text of an entry.
const MESSAGE: &str = "message";

/// What a macro of this name writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Event,
    Span,
    Failure,
}

impl Kind {
    /// The kind of the macro `name`; `None` when it logs nothing.
    pub(super) fn of(name: &str) -> Option<Self> {
        if name == FAILURE {
            Some(Self::Failure)
        } else if EVENTS.contains(&name) {
            Some(Self::Event)
        } else if SPANS.contains(&name) {
            Some(Self::Span)
        } else {
            None
        }
    }
}

/// The value of a text literal; `None` for any other token.
pub(super) fn text_of(token: &TokenTree) -> Option<String> {
    let TokenTree::Literal(literal) = token else {
        return None;
    };
    quoted(literal)
}

fn quoted(literal: &Literal) -> Option<String> {
    let source = literal.to_string();
    let (_, inside) = source.split_once('"')?;
    let (text, _) = inside.rsplit_once('"')?;
    Some(text.to_owned())
}

/// Whether `token` is the sign `sign`.
pub(super) fn is_sign(token: &TokenTree, sign: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == sign)
}

/// What the gate knows around a statement.
#[derive(Clone, Copy)]
pub(super) struct Context<'source> {
    /// The line that a finding names.
    pub(super) line: usize,
    /// The fields that a line may have.
    pub(super) fields: &'source BTreeSet<String>,
    /// The names that the statement sees.
    pub(super) names: &'source Names,
}

/// The rules that the statement `name!(tokens)` breaks.
pub(super) fn check(
    (name, kind): (&str, Kind),
    tokens: TokenStream,
    context: Context<'_>,
) -> Vec<Finding> {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let mut statement = Statement {
        context,
        found: Vec::new(),
        is_span: kind == Kind::Span,
        after_message: false,
    };
    match kind {
        Kind::Failure => statement.failure(&tokens),
        Kind::Span => statement.arguments(&tokens),
        Kind::Event => {
            if is_error(name, &tokens) {
                statement.report(Rule::ErrorLevel, format!("{name}!"));
            }
            statement.arguments(&tokens);
        }
    }
    statement.found
}

/// Whether an entry is written at `ERROR`.
fn is_error(name: &str, tokens: &[TokenTree]) -> bool {
    name == "error"
        || (name == "event"
            && split(tokens, ',')
                .any(|part| names_a_path(part) && last_name(part).as_deref() == Some("ERROR")))
}

/// The parts of `tokens` between the signs `sign`.
fn split(tokens: &[TokenTree], sign: char) -> impl Iterator<Item = &[TokenTree]> {
    tokens
        .split(move |token| is_sign(token, sign))
        .filter(|part| !part.is_empty())
}

/// Whether `part` is a path such as `Level::ERROR` or a plain name.
fn names_a_path(part: &[TokenTree]) -> bool {
    part.iter()
        .all(|token| matches!(token, TokenTree::Ident(_)) || is_sign(token, ':'))
}

fn last_name(part: &[TokenTree]) -> Option<String> {
    part.last().map(ToString::to_string)
}

/// Whether `part` is one of the settings `target: …`, `parent: …` and `name: …`.
fn is_setting(part: &[TokenTree]) -> bool {
    matches!(part, [TokenTree::Ident(_), colon, next, ..] if is_sign(colon, ':') && !is_sign(next, ':'))
}

/// The dotted name at the start of `part` and what follows it.
fn dotted(part: &[TokenTree]) -> (String, &[TokenTree]) {
    let length = part
        .iter()
        .take_while(|token| matches!(token, TokenTree::Ident(_)) || is_sign(token, '.'))
        .count();
    let (name, rest) = part.split_at(length);
    (name.iter().map(ToString::to_string).collect(), rest)
}

/// The rules that a value breaks which `.record("name", value)` gives to a field of a span.
pub(super) fn check_record(name: &str, value: &[TokenTree], context: Context<'_>) -> Vec<Finding> {
    let mut statement = Statement {
        context,
        found: Vec::new(),
        is_span: true,
        after_message: false,
    };
    statement.field(name, value);
    statement.found
}

struct Statement<'source> {
    context: Context<'source>,
    found: Vec<Finding>,
    is_span: bool,
    after_message: bool,
}

impl Statement<'_> {
    fn report<S: Into<String>>(&mut self, rule: Rule, subject: S) {
        self.found
            .push(Finding::new(self.context.line, rule, subject));
    }

    /// `LEVEL, failure, message; field = value, …`
    fn failure(&mut self, tokens: &[TokenTree]) {
        let mut halves = tokens.splitn(2, |token| is_sign(token, ';'));
        let message = halves.next().and_then(|left| split(left, ',').nth(2));
        let fixed = message.is_some_and(|message| self.is_fixed_message(message));
        if !fixed {
            self.report(Rule::MessageValue, FAILURE);
        }
        self.arguments(halves.next().unwrap_or_default());
    }

    fn arguments(&mut self, tokens: &[TokenTree]) {
        for part in split(tokens, ',') {
            self.argument(part);
        }
    }

    fn argument(&mut self, part: &[TokenTree]) {
        if is_setting(part) {
            return;
        }
        match part {
            [TokenTree::Group(group)] if group.delimiter() == Delimiter::Brace => {
                let inside: Vec<_> = group.stream().into_iter().collect();
                self.arguments(&inside);
            }
            [text @ TokenTree::Literal(_)] => self.message(text),
            [sigil, name @ ..] if is_sign(sigil, '%') || is_sign(sigil, '?') => {
                self.field(&dotted(name).0, part);
            }
            _ => self.named(part),
        }
    }

    /// The message of an entry. The text of a span is its name, and fields follow it.
    fn message(&mut self, token: &TokenTree) {
        if self.is_span {
            return;
        }
        self.after_message = true;
        if !self.is_fixed_message(std::slice::from_ref(token)) {
            self.report(Rule::MessageValue, MESSAGE);
        }
    }

    /// Whether `part` is a message without a value: a fixed text, or a name that stands for one.
    /// What `{}` takes comes after the message and is checked there.
    fn is_fixed_message(&self, part: &[TokenTree]) -> bool {
        match part {
            [text @ TokenTree::Literal(_)] => text_of(text).is_some_and(|text| {
                holes(&text.replace("{{", "")).all(|name| self.context.names.is_fixed_name(name))
            }),
            _ => self.context.names.is_fixed(part),
        }
    }

    /// `name = value`, the short form `name`, a level or an argument of the message.
    fn named(&mut self, part: &[TokenTree]) {
        let (name, rest) = dotted(part);
        match rest {
            [equals, value @ ..] if is_sign(equals, '=') => self.field(&name, value),
            [] if self.after_message => {
                if !self.context.names.is_fixed_name(&name) {
                    self.report(Rule::MessageValue, name);
                }
            }
            [] => self.field(&name, &[]),
            _ if names_a_path(part) && (!self.after_message || is_constant_path(part)) => {}
            [text, equals, value @ ..] if is_sign(equals, '=') => {
                self.field(&text_of(text).unwrap_or_default(), value);
            }
            _ => self.report(Rule::MessageValue, MESSAGE),
        }
    }

    fn field(&mut self, name: &str, value: &[TokenTree]) {
        // The short form `name` is a value of that name.
        let comes_from = |origin| self.context.names.origin(name) == Some(origin);
        let is_short = value.is_empty();
        let is_error = names_an_error(name)
            || (is_short && comes_from(Origin::Error))
            || self.takes(value, Origin::Error, names_an_error);
        let is_personal = (is_short && comes_from(Origin::Personal))
            || self.takes(value, Origin::Personal, names_personal_data)
            || (is_a_copy(value) && any_name(value, &names_client_data));
        if is_error {
            self.report(Rule::RawError, name);
        } else if !self.context.fields.contains(name) {
            self.report(Rule::UnknownField, name);
        }
        if is_personal {
            self.report(Rule::PersonalValue, name);
        }
        let is_fixed = if is_short {
            self.context.names.is_fixed_name(name)
        } else {
            self.context.names.is_fixed(without_sigil(value))
        };
        if name == MESSAGE && !is_fixed {
            self.report(Rule::MessageValue, MESSAGE);
        }
        if value.first().is_some_and(|sigil| is_sign(sigil, '?')) || prints_debug(value) {
            self.report(Rule::DebugValue, name);
        }
    }

    /// Whether `value` uses a name of this kind, or one that came from it.
    fn takes(&self, value: &[TokenTree], origin: Origin, is_named: fn(&str) -> bool) -> bool {
        any_name(value, &|name| {
            is_named(name) || self.context.names.origin(name) == Some(origin)
        })
    }
}

/// `value` without the `%` or `?` before it.
fn without_sigil(value: &[TokenTree]) -> &[TokenTree] {
    match value {
        [sigil, value @ ..] if is_sign(sigil, '%') || is_sign(sigil, '?') => value,
        _ => value,
    }
}

/// Whether a value goes through `Debug`: `field::debug(…)` or a format string with `:?`.
fn prints_debug(tokens: &[TokenTree]) -> bool {
    tokens.iter().any(|token| match token {
        TokenTree::Ident(name) => name == "debug",
        TokenTree::Literal(literal) => quoted(literal).is_some_and(|text| text.contains("?}")),
        TokenTree::Group(group) => {
            let inside: Vec<_> = group.stream().into_iter().collect();
            prints_debug(&inside)
        }
        TokenTree::Punct(_) => false,
    })
}

#[cfg(test)]
mod tests;
