//! Walks the tokens of one source file and leaves out its tests.

use std::collections::BTreeSet;

use proc_macro2::{Delimiter, Group, LexError, TokenStream, TokenTree};

use super::names::Names;
use super::statement::{self, Context, Kind, is_sign, text_of};
use super::{Finding, Rule, causes, output, secrets};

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
        names: Names::default(),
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
    names: Names,
    found: Vec<Finding>,
}

impl Walk<'_> {
    /// `awaited` when the tokens are the arms of a `match` on a call of a dependency.
    fn tokens(&mut self, tokens: TokenStream, awaited: bool) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        let mut index = 0_usize;
        self.names.open();
        while let Some(from) = tokens.get(index..).filter(|from| !from.is_empty()) {
            if is_test(from) {
                index = index.saturating_add(end_of_item(from)).saturating_add(1);
                continue;
            }
            self.names.learn(&tokens, index);
            self.statement(from);
            self.attribute(from);
            self.secrets(from);
            self.renamed(from);
            self.record(from);
            self.output(&tokens, index);
            self.cause(&tokens, index, awaited);
            if let Some(TokenTree::Group(group)) = from.first() {
                self.group(group, &tokens, index, awaited);
            }
            index = index.saturating_add(1);
        }
        self.names.close();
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
        let context = self.context(name.span().start().line);
        let found = statement::check((&name_text, kind), group.stream(), context);
        self.found.extend(found);
    }

    const fn context(&self, line: usize) -> Context<'_> {
        Context {
            line,
            fields: self.fields,
            names: &self.names,
        }
    }

    /// `#[instrument(…)]`
    fn attribute(&mut self, from: &[TokenTree]) {
        let [hash, TokenTree::Group(group), ..] = from else {
            return;
        };
        if is_sign(hash, '#') {
            let line = group.span_open().start().line;
            self.instrument(group.stream(), line);
        }
    }

    /// `instrument(…)`, also inside `cfg_attr(…)`. The attribute may only skip every argument, name
    /// the span and give it listed fields: `ret` and `err` write what the function returns.
    fn instrument(&mut self, attribute: TokenStream, line: usize) {
        let tokens: Vec<_> = attribute.into_iter().collect();
        for (index, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Ident(word) if word == "instrument" => {
                    let arguments = match tokens.get(index.saturating_add(1)) {
                        Some(TokenTree::Group(arguments)) => arguments.stream(),
                        _ => TokenStream::new(),
                    };
                    self.instrumented(arguments, line);
                }
                TokenTree::Group(group) => self.instrument(group.stream(), line),
                TokenTree::Ident(_) | TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }

    fn instrumented(&mut self, arguments: TokenStream, line: usize) {
        let arguments: Vec<_> = arguments.into_iter().collect();
        let mut skips_all = false;
        let mut writes_results = false;
        for argument in arguments.split(|token| is_sign(token, ',')) {
            let Some(TokenTree::Ident(word)) = argument.first() else {
                continue;
            };
            skips_all |= word == "skip_all";
            writes_results |= word == "ret" || word == "err";
            if let [_, TokenTree::Group(fields)] = argument
                && word == "fields"
            {
                let span = ("span", Kind::Span);
                let found = statement::check(span, fields.stream(), self.context(line));
                self.found.extend(found);
            }
        }
        if !skips_all || writes_results {
            self.found
                .push(Finding::new(line, Rule::Instrument, "instrument"));
        }
    }

    /// `#[derive(Debug)]` on a type with a readable credential.
    fn secrets(&mut self, from: &[TokenTree]) {
        for (line, field) in secrets::shown_at(from) {
            if !self.is_waived(line) {
                self.found
                    .push(Finding::new(line, Rule::ReadableSecret, field));
            }
        }
    }

    /// `use tracing::info as note;`: the macro would be called by a name that this gate does not
    /// know.
    fn renamed(&mut self, from: &[TokenTree]) {
        if let [TokenTree::Ident(word), path @ ..] = from
            && word == "use"
        {
            let end = path.iter().position(|token| is_sign(token, ';'));
            self.renamed_in(path.get(..end.unwrap_or(path.len())).unwrap_or_default());
        }
    }

    fn renamed_in(&mut self, path: &[TokenTree]) {
        for (index, token) in path.iter().enumerate() {
            match token {
                TokenTree::Group(group) => {
                    let inside: Vec<_> = group.stream().into_iter().collect();
                    self.renamed_in(&inside);
                }
                TokenTree::Ident(name)
                    if is_a_log_name(&name.to_string())
                        && matches!(path.get(index.saturating_add(1)), Some(TokenTree::Ident(word)) if word == "as") =>
                {
                    let line = name.span().start().line;
                    self.found
                        .push(Finding::new(line, Rule::Renamed, name.to_string()));
                }
                TokenTree::Ident(_) | TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }

    /// `.record("field", …)`
    fn record(&mut self, from: &[TokenTree]) {
        let [dot, TokenTree::Ident(method), TokenTree::Group(group), ..] = from else {
            return;
        };
        if !is_sign(dot, '.') || method != "record" {
            return;
        }
        let arguments: Vec<_> = group.stream().into_iter().collect();
        let [name, _comma, value @ ..] = arguments.as_slice() else {
            return;
        };
        let Some(field) = text_of(name) else {
            return;
        };
        let context = self.context(method.span().start().line);
        let found = statement::check_record(&field, value, context);
        self.found.extend(found);
    }

    /// `stdout().write_all(…)`: the text would pass neither the list of fields nor the scrubber.
    fn output(&mut self, tokens: &[TokenTree], index: usize) {
        if let Some((line, subject)) = output::written_at(tokens, &self.names, index) {
            self.found
                .push(Finding::new(line, Rule::DirectOutput, subject));
        }
    }

    fn cause(&mut self, tokens: &[TokenTree], index: usize, awaited: bool) {
        if !self.loses_causes {
            return;
        }
        let Some(subject) = causes::dropped_at((tokens, &self.names), index, awaited) else {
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

/// Whether something that writes to the log has this name.
fn is_a_log_name(name: &str) -> bool {
    name == "instrument" || Kind::of(name).is_some()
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
