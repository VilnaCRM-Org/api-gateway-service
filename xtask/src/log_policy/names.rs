//! What the names of a function stand for, as far as its tokens tell.
//!
//! A message is a fixed text, and `"{message}"` shows only a name. This module follows the name to
//! its `let`, its parameter or its pattern. A name that it cannot follow is no fixed text.

use std::collections::BTreeMap;

use proc_macro2::{Delimiter, TokenTree};

use super::statement::is_sign;
use super::values::{self, names_an_error, names_client_data};
use super::{causes, output};

/// The macros of the compiler whose text is part of the source.
const FIXED_MACROS: [&str; 3] = ["concat", "stringify", "env"];

/// What a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// A literal, a constant, or a choice between them.
    Fixed,
    /// The text or a copy of an error.
    Error,
    /// The text or a copy of personal data, of a credential or of a part of a request.
    Personal,
    /// The result of a call of a dependency, which may hold an error.
    Result,
    /// The standard output or the standard error of the process.
    Output,
    /// Anything else.
    Other,
}

/// The names that are visible at one place, with the block they belong to.
#[derive(Debug, Default)]
pub(super) struct Names {
    blocks: Vec<BTreeMap<String, Origin>>,
}

impl Names {
    /// Enters a block.
    pub(super) fn open(&mut self) {
        self.blocks.push(BTreeMap::new());
    }

    /// Leaves the block and forgets its names.
    pub(super) fn close(&mut self) {
        self.blocks.pop();
    }

    /// Where the value of `name` comes from; `None` for a name that nothing here gave a value.
    pub(super) fn origin(&self, name: &str) -> Option<Origin> {
        self.blocks
            .iter()
            .rev()
            .find_map(|block| block.get(name).copied())
    }

    /// Whether `name` is a constant or stands for a fixed text.
    pub(super) fn is_fixed_name(&self, name: &str) -> bool {
        is_constant(name) || self.origin(name) == Some(Origin::Fixed)
    }

    /// Learns the names that the token at `index` gives a value to.
    pub(super) fn learn(&mut self, tokens: &[TokenTree], index: usize) {
        let Some((before, [first, after @ ..])) = tokens.split_at_checked(index) else {
            return;
        };
        match first {
            TokenTree::Ident(word) if word == "let" => self.learn_let(after),
            TokenTree::Ident(word) if word == "fn" => self.learn_parameters(after),
            TokenTree::Ident(word) if word == "for" => {
                self.hide(until(after, |token| {
                    is_word(token, "in") || is_brace(token)
                }));
            }
            _ if is_sign(first, '|') && starts_a_closure(before) => {
                self.hide(until(after, |token| is_sign(token, '|')));
            }
            _ if is_sign(first, '=') && after.first().is_some_and(|sign| is_sign(sign, '>')) => {
                self.hide(arm_pattern(before));
            }
            TokenTree::Group(_)
            | TokenTree::Ident(_)
            | TokenTree::Punct(_)
            | TokenTree::Literal(_) => {}
        }
    }

    /// `let name: Type = value;`, or a pattern with names of its own.
    fn learn_let(&mut self, after: &[TokenTree]) {
        let bound = until(after, |token| is_sign(token, '=') || is_sign(token, ';'));
        let value = after
            .get(bound.len().saturating_add(1)..)
            .map_or_default(|value| until(value, |token| is_sign(token, ';')));
        let (bound, is_mutable) = match bound {
            [first, name @ ..] if is_word(first, "mut") => (name, true),
            _ => (bound, false),
        };
        match typed(bound) {
            ([TokenTree::Ident(name)], kind) => {
                let name = name.to_string();
                let origin = if is_static_text(kind) {
                    Origin::Fixed
                } else {
                    self.origin_of_let(&name, value, is_mutable)
                };
                self.set(name, origin);
            }
            (pattern, _) => self.hide(pattern),
        }
    }

    fn origin_of_let(&self, name: &str, value: &[TokenTree], is_mutable: bool) -> Origin {
        let is_shadow =
            matches!(value, [first, dot, ..] if is_word(first, name) && is_sign(dot, '.'));
        // `let r = r.ok();` still drops what `r` was, and the walk reads the method after this.
        if is_shadow && self.origin(name) == Some(Origin::Result) {
            return Origin::Result;
        }
        let origin = self.origin_of(value);
        if is_mutable && origin == Origin::Fixed {
            Origin::Other
        } else {
            origin
        }
    }

    /// The parameters of `fn name<…>(…)`: a `&'static str` is a fixed text at every call.
    fn learn_parameters(&mut self, after: &[TokenTree]) {
        let mut depth = 0_usize;
        let mut previous = None;
        for token in after {
            if is_sign(token, '<') {
                depth = depth.saturating_add(1);
            } else if is_sign(token, '>') && !previous.is_some_and(|sign| is_sign(sign, '-')) {
                depth = depth.saturating_sub(1);
            }
            if let TokenTree::Group(group) = token
                && depth == 0
                && group.delimiter() == Delimiter::Parenthesis
            {
                let inside: Vec<_> = group.stream().into_iter().collect();
                for parameter in inside.split(|token| is_sign(token, ',')) {
                    self.learn_parameter(parameter);
                }
                return;
            }
            previous = Some(token);
        }
    }

    fn learn_parameter(&mut self, parameter: &[TokenTree]) {
        match typed(parameter) {
            ([TokenTree::Ident(name)], kind) if is_static_text(kind) => {
                self.set(name.to_string(), Origin::Fixed);
            }
            (pattern, _) => self.hide(pattern),
        }
    }

    /// Gives every name of a pattern an unknown value.
    fn hide(&mut self, pattern: &[TokenTree]) {
        for token in pattern {
            match token {
                TokenTree::Ident(name) => self.set(name.to_string(), Origin::Other),
                TokenTree::Group(group) => {
                    let inside: Vec<_> = group.stream().into_iter().collect();
                    self.hide(&inside);
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }

    fn set(&mut self, name: String, origin: Origin) {
        if let Some(block) = self.blocks.last_mut() {
            block.insert(name, origin);
        }
    }

    fn origin_of(&self, value: &[TokenTree]) -> Origin {
        if self.is_fixed(value) {
            Origin::Fixed
        } else if causes::is_a_result(value) {
            Origin::Result
        } else if output::is_output(value) {
            Origin::Output
        } else if !values::is_a_copy(value) {
            Origin::Other
        } else if values::any_name(value, &|name| {
            names_an_error(name) || self.origin(name) == Some(Origin::Error)
        }) {
            Origin::Error
        } else if values::any_name(value, &|name| {
            names_client_data(name) || self.origin(name) == Some(Origin::Personal)
        }) {
            Origin::Personal
        } else {
            Origin::Other
        }
    }

    /// Whether the text of `value` is part of the source, whatever the program does.
    pub(super) fn is_fixed(&self, value: &[TokenTree]) -> bool {
        match value {
            [TokenTree::Literal(_)] => true,
            [TokenTree::Ident(name)] => self.is_fixed_name(&name.to_string()),
            [TokenTree::Group(group)] if group.delimiter() != Delimiter::Bracket => {
                let inside: Vec<_> = group.stream().into_iter().collect();
                self.is_fixed(&inside)
            }
            [borrow, value @ ..] if is_sign(borrow, '&') => self.is_fixed(value),
            [TokenTree::Ident(name), bang, TokenTree::Group(_)] if is_sign(bang, '!') => {
                FIXED_MACROS.iter().any(|fixed| name == fixed)
            }
            [word, rest @ ..] if is_word(word, "if") => self.is_fixed_choice(rest),
            [word, .., TokenTree::Group(arms)] if is_word(word, "match") => {
                let inside: Vec<_> = arms.stream().into_iter().collect();
                self.is_fixed_match(&inside)
            }
            _ => is_constant_path(value),
        }
    }

    /// `condition { "a" } else { "b" }`
    fn is_fixed_choice(&self, tokens: &[TokenTree]) -> bool {
        let blocks: Vec<_> = tokens.iter().filter(|token| is_brace(token)).collect();
        blocks.len() > 1
            && blocks
                .into_iter()
                .all(|block| self.is_fixed(std::slice::from_ref(block)))
    }

    /// `pattern => "a", pattern => "b"`
    fn is_fixed_match(&self, mut arms: &[TokenTree]) -> bool {
        let mut found = false;
        while let Some(value) = after_arrow(arms) {
            let text = if value.first().is_some_and(is_brace) {
                value.get(..1).unwrap_or_default()
            } else {
                until(value, |token| is_sign(token, ','))
            };
            if !self.is_fixed(text) {
                return false;
            }
            found = true;
            arms = value.get(text.len()..).unwrap_or_default();
        }
        found
    }
}

/// Whether a constant is meant: its text is part of the source.
pub(super) fn is_constant(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_uppercase())
        && name.chars().all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
}

/// Whether `part` is a path to a constant, such as `texts::LATE`.
pub(super) fn is_constant_path(part: &[TokenTree]) -> bool {
    part.iter()
        .all(|token| matches!(token, TokenTree::Ident(_)) || is_sign(token, ':'))
        && part
            .last()
            .is_some_and(|last| is_constant(&last.to_string()))
}

fn is_word(token: &TokenTree, word: &str) -> bool {
    matches!(token, TokenTree::Ident(name) if name == word)
}

fn is_brace(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

/// The tokens before the first one that `ends` them.
fn until(tokens: &[TokenTree], ends: impl Fn(&TokenTree) -> bool) -> &[TokenTree] {
    let end = tokens.iter().position(ends).unwrap_or(tokens.len());
    tokens.get(..end).unwrap_or_default()
}

/// A pattern and its type: the parts before and after a `:`. A pattern that starts with a path has
/// no such name: all of it is the pattern.
fn typed(bound: &[TokenTree]) -> (&[TokenTree], &[TokenTree]) {
    match bound {
        [_name, colon, kind @ ..]
            if is_sign(colon, ':') && !kind.first().is_some_and(|sign| is_sign(sign, ':')) =>
        {
            (bound.get(..1).unwrap_or_default(), kind)
        }
        _ => (bound, &[]),
    }
}

/// `&'static str`
fn is_static_text(kind: &[TokenTree]) -> bool {
    matches!(kind, [borrow, quote, life, text]
        if is_sign(borrow, '&') && is_sign(quote, '\'') && is_word(life, "static") && is_word(text, "str"))
}

/// Whether a `|` after `before` opens the parameters of a closure and is no operator.
fn starts_a_closure(before: &[TokenTree]) -> bool {
    match before.last() {
        None => true,
        Some(TokenTree::Punct(sign)) => !['|', '?'].contains(&sign.as_char()),
        Some(TokenTree::Ident(word)) => word == "move" || word == "return",
        Some(TokenTree::Group(_) | TokenTree::Literal(_)) => false,
    }
}

/// The pattern of the arm whose `=>` follows `before`.
fn arm_pattern(before: &[TokenTree]) -> &[TokenTree] {
    let start = before
        .iter()
        .rposition(|token| is_sign(token, ','))
        .map_or(0, |comma| comma.saturating_add(1));
    before.get(start..).unwrap_or_default()
}

/// What follows the first `=>`.
fn after_arrow(arms: &[TokenTree]) -> Option<&[TokenTree]> {
    let arrow = arms.windows(2).position(
        |pair| matches!(pair, [line, head] if is_sign(line, '=') && is_sign(head, '>')),
    )?;
    arms.get(arrow.saturating_add(2)..)
}

#[cfg(test)]
mod tests;
