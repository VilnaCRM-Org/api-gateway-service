//! Texts that go to the standard output or error without the log layer.

use proc_macro2::{Delimiter, Ident, TokenTree};

use super::names::{Names, Origin};
use super::statement::is_sign;

/// The functions of the standard library that open an output of the process.
const OUTPUTS: [&str; 2] = ["stdout", "stderr"];

/// The macros that write to their first argument.
const WRITERS: [&str; 2] = ["write", "writeln"];

/// Whether `value` opens an output: `std::io::stdout()`, also with `.lock()` after it.
pub(super) fn is_output(value: &[TokenTree]) -> bool {
    (0..value.len()).any(|index| after_opened(value, index).is_some())
}

/// The line and the name of the output that the tokens at `index` write to. To hand it on, as the
/// log layer is given its writer, is no finding.
pub(super) fn written_at(
    tokens: &[TokenTree],
    names: &Names,
    index: usize,
) -> Option<(usize, String)> {
    let from = tokens.get(index..)?;
    let calls_a_method = |after: &[TokenTree]| after.first().is_some_and(|sign| is_sign(sign, '.'));
    match from {
        [TokenTree::Ident(name), after @ ..]
            if (is_named(name, names) && !is_member(tokens, index) && calls_a_method(after))
                || after_opened(tokens, index).is_some_and(calls_a_method) =>
        {
            Some(found(name))
        }
        [
            TokenTree::Ident(word),
            bang,
            TokenTree::Group(arguments),
            ..,
        ] if is_sign(bang, '!') && WRITERS.iter().any(|writer| word == writer) => {
            let arguments: Vec<_> = arguments.stream().into_iter().collect();
            let target = arguments.split(|token| is_sign(token, ',')).next()?;
            let is_written = is_output(target)
                || target
                    .iter()
                    .any(|token| matches!(token, TokenTree::Ident(name) if is_named(name, names)));
            is_written.then(|| found(word))
        }
        _ => None,
    }
}

/// What follows `stdout()` or `stdout().lock()` at `index`; `None` for anything else, also for the
/// method `.stdout()` of another value.
fn after_opened(tokens: &[TokenTree], index: usize) -> Option<&[TokenTree]> {
    match tokens.get(index..)? {
        [TokenTree::Ident(name), TokenTree::Group(empty), after @ ..]
            if OUTPUTS.iter().any(|output| name == output)
                && empty.delimiter() == Delimiter::Parenthesis
                && empty.stream().is_empty()
                && !is_member(tokens, index) =>
        {
            match after {
                [
                    _dot,
                    TokenTree::Ident(lock),
                    TokenTree::Group(_),
                    after @ ..,
                ] if lock == "lock" => Some(after),
                _ => Some(after),
            }
        }
        _ => None,
    }
}

/// Whether the name at `index` follows a `.`.
fn is_member(tokens: &[TokenTree], index: usize) -> bool {
    index
        .checked_sub(1)
        .and_then(|before| tokens.get(before))
        .is_some_and(|sign| is_sign(sign, '.'))
}

fn is_named(name: &Ident, names: &Names) -> bool {
    names.origin(&name.to_string()) == Some(Origin::Output)
}

fn found(name: &Ident) -> (usize, String) {
    (name.span().start().line, name.to_string())
}

#[cfg(test)]
mod tests;
