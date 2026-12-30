//! Types whose derived `Debug` output would show a credential or personal data.

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::statement::is_sign;
use super::values::names_personal_data;

/// The types that hold a text as it came.
const TEXTS: [&str; 8] = [
    "Bytes",
    "Cow",
    "HeaderValue",
    "Map",
    "String",
    "Value",
    "Vec",
    "str",
];

/// The account of a machine, which a name such as `sasl_username` means.
const ACCOUNT: &str = "username";

/// The wrapper whose `Debug` output is `[REDACTED]`.
const WRAPPER: &str = "Sensitive";

/// The fields that a type at the start of `from` shows through `#[derive(Debug)]`, with their lines.
pub(super) fn shown_at(from: &[TokenTree]) -> Vec<(usize, String)> {
    let [hash, TokenTree::Group(attribute), item @ ..] = from else {
        return Vec::new();
    };
    if !is_sign(hash, '#') || !derives_debug(&attribute.stream()) {
        return Vec::new();
    }
    let body = item
        .iter()
        .take_while(|token| !is_sign(token, ';'))
        .find_map(|token| match token {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                Some(group.stream())
            }
            TokenTree::Group(_)
            | TokenTree::Ident(_)
            | TokenTree::Punct(_)
            | TokenTree::Literal(_) => None,
        });
    body.map_or_default(shown)
}

fn derives_debug(attribute: &TokenStream) -> bool {
    let words = attribute.to_string();
    let mut words = words.split(|character: char| !character.is_alphanumeric());
    words.next() == Some("derive") && words.any(|word| word == "Debug")
}

/// The fields of a struct, or of the variants of an enum.
fn shown(body: TokenStream) -> Vec<(usize, String)> {
    let tokens: Vec<_> = body.into_iter().collect();
    let mut found = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                found.extend(shown(group.stream()));
            }
            TokenTree::Ident(name) if is_secret(&name.to_string()) => {
                let after = tokens.get(index.saturating_add(1)..).unwrap_or_default();
                if holds_a_text(after) {
                    found.push((name.span().start().line, name.to_string()));
                }
            }
            TokenTree::Group(_)
            | TokenTree::Ident(_)
            | TokenTree::Punct(_)
            | TokenTree::Literal(_) => {}
        }
    }
    found
}

fn is_secret(name: &str) -> bool {
    names_personal_data(name) && !name.ends_with(ACCOUNT)
}

/// Whether `: Type,` is a type that shows a text.
fn holds_a_text(after: &[TokenTree]) -> bool {
    let [colon, kind @ ..] = after else {
        return false;
    };
    let words: Vec<_> = kind
        .iter()
        .take_while(|token| !is_sign(token, ','))
        .map(ToString::to_string)
        .collect();
    is_sign(colon, ':')
        && words.first().is_some_and(|first| first != ":")
        && !words.iter().any(|word| word == WRAPPER)
        && words.iter().any(|word| TEXTS.contains(&word.as_str()))
}

#[cfg(test)]
mod tests;
