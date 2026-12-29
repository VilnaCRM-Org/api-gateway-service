//! Calls to a dependency whose error is dropped.

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::statement::is_sign;

/// The words that mark a call of a dependency: an awaited one or one of the standard library.
const CALLS: [&str; 5] = ["await", "fs", "File", "OpenOptions", "TcpStream"];

/// A limit that elapsed says all there is to say.
const SAYS_NOTHING_MORE: &str = "_elapsed";

/// The methods that drop the error whatever their argument is.
const DROPPING: [&str; 4] = ["ok", "unwrap_or", "unwrap_or_default", "map_or"];

/// The methods that hand the error to a closure.
const HANDLING: [&str; 4] = ["map_err", "unwrap_or_else", "or_else", "map_or_else"];

/// The method or the pattern at `index` that drops the error of a call, `awaited` when the tokens
/// are the arms of a `match` on such a call.
pub(super) fn dropped_at(tokens: &[TokenTree], index: usize, awaited: bool) -> Option<String> {
    let (before, from) = tokens.split_at_checked(index)?;
    match from {
        [
            dot,
            TokenTree::Ident(method),
            TokenTree::Group(arguments),
            ..,
        ] if is_sign(dot, '.') && drops(&method.to_string(), arguments.stream()) => {
            calls(link(before)).then(|| method.to_string())
        }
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
        && inside.next().is_some_and(|name| is_ignored(&name))
}

/// Whether a pattern names its value only to drop it.
fn ignores(pattern: TokenStream) -> bool {
    let mut inside = pattern.into_iter();
    inside.next().is_some_and(|name| is_ignored(&name)) && inside.next().is_none()
}

fn is_ignored(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Ident(name)
        if name.to_string().starts_with('_') && name != SAYS_NOTHING_MORE)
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
    tokens.iter().any(
        |token| matches!(token, TokenTree::Ident(word) if CALLS.iter().any(|call| word == call)),
    )
}

#[cfg(test)]
mod tests;
