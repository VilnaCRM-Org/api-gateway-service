//! Walks the tokens of one source file and leaves out its tests.

use std::collections::BTreeSet;

use proc_macro2::{Delimiter, Group, LexError, TokenStream, TokenTree};

use super::statement::{self, Kind, is_sign, text_of};
use super::{Finding, Rule, causes};

/// The start of the comment that keeps a dropped cause.
const WAIVER: &str = "// log-policy: ";

/// The shortest reason that says something.
const SHORTEST_REASON: usize = 15;

/// The findings of the source `text`, by line. `loses_causes` adds the rule about dropped causes.
pub(super) fn check(
    text: &str,
    fields: &BTreeSet<String>,
    loses_causes: bool,
) -> Result<Vec<Finding>, LexError> {
    let mut walk = Walk {
        lines: text.lines().collect(),
        fields,
        loses_causes,
        found: Vec::new(),
    };
    walk.tokens(text.parse()?, false);
    walk.found.sort();
    Ok(walk.found)
}

struct Walk<'source> {
    lines: Vec<&'source str>,
    fields: &'source BTreeSet<String>,
    loses_causes: bool,
    found: Vec<Finding>,
}

impl Walk<'_> {
    /// `awaited` when the tokens are the arms of a `match` on a call of a dependency.
    fn tokens(&mut self, tokens: TokenStream, awaited: bool) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        let mut index = 0_usize;
        while let Some(from) = tokens.get(index..).filter(|from| !from.is_empty()) {
            if is_test(from) {
                index = index.saturating_add(end_of_item(from)).saturating_add(1);
                continue;
            }
            self.statement(from);
            self.attribute(from);
            self.record(from);
            self.cause(&tokens, index, awaited);
            if let Some(TokenTree::Group(group)) = from.first() {
                self.group(group, &tokens, index, awaited);
            }
            index = index.saturating_add(1);
        }
    }

    fn group(&mut self, group: &Group, tokens: &[TokenTree], index: usize, awaited: bool) {
        let awaited = if group.delimiter() == Delimiter::Brace {
            causes::matches_a_call(tokens, index)
        } else {
            awaited
        };
        self.tokens(group.stream(), awaited);
    }

    /// `name!(…)`
    fn statement(&mut self, from: &[TokenTree]) {
        let [TokenTree::Ident(name), bang, TokenTree::Group(group), ..] = from else {
            return;
        };
        let name_text = name.to_string();
        let Some(kind) = Kind::of(&name_text).filter(|_| is_sign(bang, '!')) else {
            return;
        };
        self.found.extend(statement::check(
            (&name_text, kind),
            name.span().start().line,
            group.stream(),
            self.fields,
        ));
    }

    /// `#[instrument(…)]`
    fn attribute(&mut self, from: &[TokenTree]) {
        let [hash, TokenTree::Group(group), ..] = from else {
            return;
        };
        let source = group.stream().to_string();
        let instruments = source
            .split(|character: char| !character.is_alphanumeric())
            .any(|word| word == "instrument");
        if is_sign(hash, '#') && instruments && !source.contains("skip_all") {
            let line = group.span_open().start().line;
            self.found
                .push(Finding::new(line, Rule::Instrument, "instrument"));
        }
    }

    /// `.record("field", …)`
    fn record(&mut self, from: &[TokenTree]) {
        let [dot, TokenTree::Ident(method), TokenTree::Group(group), ..] = from else {
            return;
        };
        let field = group.stream().into_iter().next();
        let Some(field) = field.as_ref().and_then(text_of) else {
            return;
        };
        if is_sign(dot, '.') && method == "record" && !self.fields.contains(&field) {
            let line = method.span().start().line;
            self.found
                .push(Finding::new(line, Rule::UnknownField, field));
        }
    }

    fn cause(&mut self, tokens: &[TokenTree], index: usize, awaited: bool) {
        if !self.loses_causes {
            return;
        }
        let Some(subject) = causes::dropped_at(tokens, index, awaited) else {
            return;
        };
        let line = tokens
            .get(index)
            .map_or(0, |token| token.span().start().line);
        if !self.is_waived(line) {
            self.found
                .push(Finding::new(line, Rule::LostCause, subject));
        }
    }

    /// Whether the statement that `line` is part of has a comment with a reason above it or inside.
    fn is_waived(&self, line: usize) -> bool {
        self.lines
            .iter()
            .take(line)
            .rev()
            .enumerate()
            .take_while(|(above, text)| *above == 0 || !ends_a_statement(text))
            .any(|(_, text)| is_waiver(text))
    }
}

fn is_waiver(line: &str) -> bool {
    line.trim_start()
        .strip_prefix(WAIVER)
        .is_some_and(|reason| reason.len() >= SHORTEST_REASON)
}

fn ends_a_statement(line: &str) -> bool {
    !line.trim_start().starts_with("//") && line.trim_end().ends_with([';', '{', '}'])
}

/// Whether an item for tests starts here: `#[cfg(test)]` or `#[test]`.
fn is_test(from: &[TokenTree]) -> bool {
    let [hash, TokenTree::Group(attribute), ..] = from else {
        return false;
    };
    let source: String = attribute.stream().to_string().split_whitespace().collect();
    is_sign(hash, '#') && (source == "test" || source == "cfg(test)")
}

/// The position of the last token of the item: its body or its `;`.
fn end_of_item(from: &[TokenTree]) -> usize {
    from.iter()
        .position(|token| {
            is_sign(token, ';')
                || matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
        })
        .unwrap_or(from.len())
}

#[cfg(test)]
mod tests;
