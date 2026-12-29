//! Which values a log statement may not take, by the names they go by.

use proc_macro2::{TokenStream, TokenTree};

/// The names that a value which is an error goes by.
const ERRORS: [&str; 4] = ["error", "err", "e", "cause"];

/// The last word of a longer name of an error, such as `io_error`.
const ERROR_ENDS: [&str; 3] = ["_error", "_err", "_cause"];

/// The words that name personal data or a credential in any longer name, such as `owner_email`.
const PERSONAL_WORDS: [&str; 22] = [
    "authorization",
    "cookie",
    "cookies",
    "credential",
    "credentials",
    "email",
    "emails",
    "initials",
    "mail",
    "mails",
    "msisdn",
    "otp",
    "passphrase",
    "passwd",
    "password",
    "passwords",
    "phone",
    "secret",
    "secrets",
    "surname",
    "token",
    "username",
];

/// Names of more than one word that mean personal data or a credential.
const PERSONAL_NAMES: [&str; 10] = [
    "access_key",
    "api_key",
    "first_name",
    "full_name",
    "last_name",
    "private_key",
    "recovery_code",
    "session_id",
    "user_agent",
    "user_name",
];

/// The last word of a name that is about personal data or a credential and holds none.
const NEUTRAL_ENDS: [&str; 8] = [
    "_count",
    "_file",
    "_kind",
    "_lifetime",
    "_namespace",
    "_path",
    "_ttl",
    "_type",
];

/// The calls that hand on the value that they are called on, or put it into a text.
const COPIES: [&str; 14] = [
    "as_deref",
    "as_ref",
    "as_str",
    "as_text",
    "borrow",
    "clone",
    "display",
    "expose",
    "format",
    "format_args",
    "into",
    "to_owned",
    "to_string",
    "trim",
];

/// Whether an error goes by `name`.
pub(super) fn names_an_error(name: &str) -> bool {
    ERRORS.contains(&name) || ERROR_ENDS.iter().any(|end| name.ends_with(end))
}

/// Whether personal data or a credential goes by `name`.
pub(super) fn names_personal_data(name: &str) -> bool {
    let is_part = |part: &str| {
        name.strip_prefix(part)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
            || name
                .strip_suffix(part)
                .is_some_and(|rest| rest.ends_with('_'))
    };
    !NEUTRAL_ENDS.iter().any(|end| name.ends_with(end))
        && (name.split('_').any(|word| PERSONAL_WORDS.contains(&word))
            || PERSONAL_NAMES.iter().any(|part| is_part(part)))
}

/// Whether `value` is a name, or a copy or a text of one: every call in it hands its value on.
/// What a function of the service answers, such as the kind of an error, is a value of its own.
pub(super) fn is_a_copy(value: &[TokenTree]) -> bool {
    value
        .iter()
        .zip(value.iter().skip(1).map(Some).chain([None]))
        .all(|(token, next)| match (token, next) {
            (TokenTree::Ident(call), Some(TokenTree::Group(_))) => {
                COPIES.iter().any(|copy| call == copy)
            }
            (TokenTree::Ident(word), _) => word != "if" && word != "match" && word != "await",
            _ => true,
        })
}

/// Whether a name in `value` is one that `is_meant`.
pub(super) fn any_name(value: &[TokenTree], is_meant: &impl Fn(&str) -> bool) -> bool {
    value.iter().any(|token| match token {
        TokenTree::Ident(name) => is_meant(&name.to_string()),
        TokenTree::Group(group) => any_name(&all(group.stream()), is_meant),
        TokenTree::Literal(literal) => holes(&literal.to_string()).any(is_meant),
        TokenTree::Punct(_) => false,
    })
}

fn all(stream: TokenStream) -> Vec<TokenTree> {
    stream.into_iter().collect()
}

/// The names that the format string `text` puts into itself.
pub(super) fn holes(text: &str) -> impl Iterator<Item = &str> {
    text.split('{')
        .skip(1)
        .filter_map(|after| after.split(['}', ':']).next())
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests;
