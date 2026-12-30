//! Calls to a dependency whose error is dropped.

use proc_macro2::{Delimiter, Ident, TokenStream, TokenTree};

use super::names::{Names, Origin};
use super::statement::is_sign;

/// The words that mark a call of a dependency: an awaited one or one of the standard library.
const CALLS: [&str; 5] = ["await", "fs", "File", "OpenOptions", "TcpStream"];

/// A limit that elapsed says all there is to say.
const SAYS_NOTHING_MORE: &str = "_elapsed";

/// The methods that drop the error whatever their argument is.
const DROPPING: [&str; 6] = [
    "ok",
    "unwrap_or",
    "unwrap_or_default",
    "map_or",
    "is_err",
    "is_ok",
];

/// The ones of them that only look at the result: the error is still there afterwards.
const LOOKING: [&str; 2] = ["is_err", "is_ok"];

/// The methods that hand the error to a closure.
const HANDLING: [&str; 4] = ["map_err", "unwrap_or_else", "or_else", "map_or_else"];

/// The method, the pattern or the call at `index` that drops the error of a call, `awaited` when the tokens
/// are the arms of a `match` on such a call. A method that takes a result by the name that `names`
/// knows drops its error for good; what only looks at the result (`is_err`, `match`) does not.
pub(super) fn dropped_at(
    (tokens, names): (&[TokenTree], &Names),
    index: usize,
    awaited: bool,
) -> Option<String> {
    let (before, from) = tokens.split_at_checked(index)?;
    dropped_by_a_method(before, from, names)
        .or_else(|| dropped_by_a_pattern(from, awaited))
        .or_else(|| dropped_whole(before, from))
}

/// `.ok()`, `.map_err(|_error| …)` and the like.
fn dropped_by_a_method(before: &[TokenTree], from: &[TokenTree], names: &Names) -> Option<String> {
    match from {
        [
            dot,
            TokenTree::Ident(method),
            TokenTree::Group(arguments),
            ..,
        ] if is_sign(dot, '.') && drops(&method.to_string(), arguments.stream()) => {
            let taken = link(before);
            let is_taken = !LOOKING.iter().any(|looking| method == looking);
            (calls(taken) || (is_taken && names_a_result(taken, names))).then(|| method.to_string())
        }
        _ => None,
    }
}

/// A pattern without a name for the error.
fn dropped_by_a_pattern(from: &[TokenTree], awaited: bool) -> Option<String> {
    match from {
        [
            TokenTree::Ident(error),
            TokenTree::Group(pattern),
            after @ ..,
        ] if error == "Err" && ignores(pattern.stream()) => {
            let lost = if binds(after) {
                calls(scrutinee(after))
            } else {
                awaited
            };
            lost.then(|| "Err".to_owned())
        }
        // `let Ok(…) = <call> else` and `if let Ok(…) = <call>` have no name for the error.
        [TokenTree::Ident(value), TokenTree::Group(_), after @ ..]
            if value == "Ok" && binds(after) && is_refutable(after) && calls(scrutinee(after)) =>
        {
            Some("Ok".to_owned())
        }
        // `_ =>` in a `match` on a call stands for its error.
        [TokenTree::Ident(any), line, head, ..]
            if awaited && any == "_" && is_sign(line, '=') && is_sign(head, '>') =>
        {
            Some("_".to_owned())
        }
        _ => None,
    }
}

/// A result that nothing looks at.
fn dropped_whole(before: &[TokenTree], from: &[TokenTree]) -> Option<String> {
    match from {
        // `let _ = <call>;`
        [TokenTree::Ident(word), TokenTree::Ident(name), after @ ..]
            if word == "let"
                && is_ignored(name)
                && binds(after)
                && keeps_its_error(scrutinee(after)) =>
        {
            Some(name.to_string())
        }
        // `drop(<call>)`
        [TokenTree::Ident(word), TokenTree::Group(argument), ..]
            if word == "drop"
                && !before.last().is_some_and(|sign| is_sign(sign, '.'))
                && keeps_its_error(&argument.stream().into_iter().collect::<Vec<_>>()) =>
        {
            Some("drop".to_owned())
        }
        _ => None,
    }
}

/// Whether the group at `index` holds the arms of a `match` on a call of a dependency.
pub(super) fn matches_a_call(tokens: &[TokenTree], index: usize) -> bool {
    let before = tokens.get(..index).unwrap_or_default();
    let start = before
        .iter()
        .rposition(|token| matches!(token, TokenTree::Ident(word) if word == "match"));
    start
        .and_then(|start| before.get(start..))
        .is_some_and(|between| !between.iter().any(ends_a_statement) && calls(between))
}

/// Whether `value` is the result of a call as it came back: neither `?` nor a method took it.
pub(super) fn is_a_result(value: &[TokenTree]) -> bool {
    let call = value.iter().rposition(is_a_call);
    call.and_then(|call| value.get(call..))
        .is_some_and(|after| {
            !after
                .iter()
                .any(|token| is_sign(token, '?') || is_sign(token, '.'))
        })
}

/// Whether a name in `tokens` stands for the result of a call.
fn names_a_result(tokens: &[TokenTree], names: &Names) -> bool {
    let mut is_a_member = false;
    tokens.iter().any(|token| {
        let is_free = !std::mem::replace(&mut is_a_member, is_sign(token, '.'));
        is_free
            && matches!(token, TokenTree::Ident(name)
                if names.origin(&name.to_string()) == Some(Origin::Result))
    })
}

fn ends_a_statement(token: &TokenTree) -> bool {
    is_sign(token, ';') || is_body(token)
}

fn is_body(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

fn drops(method: &str, arguments: TokenStream) -> bool {
    DROPPING.contains(&method) || (HANDLING.contains(&method) && closure_ignores(arguments))
}

/// Whether the first closure of the arguments does not use what it is given.
fn closure_ignores(arguments: TokenStream) -> bool {
    let mut inside = arguments.into_iter();
    inside.next().is_some_and(|bar| is_sign(&bar, '|'))
        && inside.next().is_some_and(|name| ignored(&name))
}

/// Whether a pattern names its value only to drop it.
fn ignores(pattern: TokenStream) -> bool {
    let mut inside = pattern.into_iter();
    inside.next().is_some_and(|name| ignored(&name)) && inside.next().is_none()
}

fn ignored(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Ident(name) if is_ignored(name))
}

fn is_ignored(name: &Ident) -> bool {
    name.to_string().starts_with('_') && name != SAYS_NOTHING_MORE
}

/// Whether `value` ends with a call whose error nobody took: no `?` and no method after it.
fn keeps_its_error(value: &[TokenTree]) -> bool {
    calls(value) && calls(link(value))
}

/// The end of the call chain that a method is called on: back to the start of the expression, or to
/// the `?` or the closure that took the error before.
fn link(before: &[TokenTree]) -> &[TokenTree] {
    let start = before
        .iter()
        .rposition(|token| {
            [';', ',', '=', '?', '|', '&']
                .iter()
                .any(|sign| is_sign(token, *sign))
                || matches!(token, TokenTree::Ident(word)
                    if word == "return" || word == "in" || HANDLING.iter().any(|taken| word == taken))
        })
        .map_or(0, |index| index.saturating_add(1));
    before.get(start..).unwrap_or_default()
}

/// Whether the pattern before `after` belongs to a `let`: `=` follows it and not `=>` or `==`.
fn binds(after: &[TokenTree]) -> bool {
    after.first().is_some_and(|sign| is_sign(sign, '='))
        && !after
            .get(1)
            .is_some_and(|sign| is_sign(sign, '>') || is_sign(sign, '='))
}

/// Whether another pattern may follow: `let Ok(…) = <call>;` compiles only for a call that cannot
/// fail.
fn is_refutable(after: &[TokenTree]) -> bool {
    after
        .iter()
        .find(|token| ends_a_statement(token))
        .is_some_and(is_body)
}

/// What `if let Err(…) = <this>` or `let Err(…) = <this> else` takes apart.
fn scrutinee(after: &[TokenTree]) -> &[TokenTree] {
    let end = after
        .iter()
        .position(ends_a_statement)
        .unwrap_or(after.len());
    after.get(..end).unwrap_or_default()
}

fn calls(tokens: &[TokenTree]) -> bool {
    tokens.iter().any(is_a_call)
}

fn is_a_call(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Ident(word) if CALLS.iter().any(|call| word == call))
}

#[cfg(test)]
mod tests;
