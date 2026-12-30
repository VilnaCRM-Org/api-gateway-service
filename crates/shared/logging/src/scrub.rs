//! The scrubber: the last net below the rules of the code.
//!
//! It knows the forms that personal data and credentials usually have. It cannot know a name, a
//! hash or a value in an encoding of its own, so a program never logs one on purpose; the static
//! gate (`cargo xtask log-policy`) and the marker test of the service check that.
//!
//! An address of the internet is cut to its network (`/24`, or `/48` for IPv6). A loopback or
//! unspecified address names nobody and stays as it is.

use std::borrow::Cow;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;

use regex::{Captures, Regex, RegexSet};

/// What replaces a scrubbed value.
pub const REDACTED: &str = "[REDACTED]";

/// The longest text that a field of a line holds, in characters. The container runtime cuts a line
/// at 16 KiB, and a piece of a line is no JSON.
pub const MAX_TEXT: usize = 2_000;

/// The longest text that the patterns read, in characters: a client chooses some texts, and the
/// patterns take time for each character. Twice [`MAX_TEXT`], because a scrubbed text is mostly shorter.
const MAX_SCRUBBED: usize = 4_000;

/// How the match of a pattern is replaced.
#[derive(Debug, Clone, Copy)]
enum Replacement {
    /// By this template; `$name` is a group of the pattern.
    Template(&'static str),
    /// By what the function answers.
    Computed(fn(&Captures<'_>) -> String),
}

/// The value after `=` or `:`, quoted or up to a delimiter; a scrubbed value stays whole.
macro_rules! value {
    () => {
        r#"(?:Some\()?(?:\[REDACTED\]|"(?:[^"\\]|\\.)*"?|'[^']*'?|[^\s,;&"'}\])]+)"#
    };
}

/// The names whose value is never written.
macro_rules! secret_name {
    () => {
        r"(?:password|passwd|pwd|passphrase|secret|token|api[_ -]?key|private[_ -]?key|credentials?|session[_ -]?id|sid|otp|recovery[_ -]?code|e?-?mail|phone|msisdn|user[_ -]?name|first[_ -]?name|last[_ -]?name|full[_ -]?name|initials)"
    };
}

/// The patterns in the order in which they are applied: what holds other forms comes first.
const RULES: [(&str, Replacement); 21] = [
    // A private key, up to its end or the end of the text.
    (
        "(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)",
        Replacement::Template(REDACTED),
    ),
    // The user and the password of a URL.
    (
        r#"(?i)(?P<scheme>\b[a-z][a-z0-9+.-]*://)(?:[^\s/?#"'<>@:]*:[^\s"'<>]*|[^\s/?#"'<>]*)@"#,
        Replacement::Template("${scheme}[REDACTED]@"),
    ),
    // An e-mail address, also in the form of a URL, with the parameters that follow it. The local
    // part is wider than any that a service accepts. Before the query strings, because `?` may stand
    // in it.
    (
        r#"[^\s@"<>()\[\],;:\\]+(?:@|%40)[\p{L}\p{N}](?:[\p{L}\p{N}.-]*[\p{L}\p{N}])?(?:[?&][^\s"'<>]*)?"#,
        Replacement::Template(REDACTED),
    ),
    // A query string: everything after the `?` of a path, or any `?name=value`.
    (
        r#"(?P<path>/[^\s?"'<>]*)\?[^\s"'<>]+"#,
        Replacement::Template("${path}?[REDACTED]"),
    ),
    (
        r#"\?[^\s"'<>=?\[]+=[^\s"'<>]*"#,
        Replacement::Template("?[REDACTED]"),
    ),
    // A header with a credential or with the program of the client, up to the end of the line.
    (
        r#"(?i)\b(?P<name>(?:proxy-)?authorization|(?:set-)?cookies?|user-agent|x-forwarded-for|forwarded)(?P<is>"?\s*[:=]\s*)[^\r\n]+"#,
        Replacement::Template("${name}${is}[REDACTED]"),
    ),
    (r#"Mozilla/\d[^\r\n"]*"#, Replacement::Template(REDACTED)),
    (
        r"(?i)\b(?P<scheme>bearer|basic|dpop)\s+[a-z0-9._~+/=-]{8,}",
        Replacement::Template("${scheme} [REDACTED]"),
    ),
    // `password=x`, `"password": "x"`, `password: x` and `password: Some("x")`.
    (
        concat!(
            r#"(?i)(?P<name>"#,
            secret_name!(),
            r#"(?:"?\s*=\s*|"?\s*:\s+|"\s*:))"#,
            value!()
        ),
        Replacement::Template("${name}[REDACTED]"),
    ),
    // `password:x`, but not the path `token::kind`.
    (
        concat!(
            r#"(?i)(?P<name>"#,
            secret_name!(),
            r#"\s*:)(?:\[REDACTED\]|"(?:[^"\\]|\\.)*"?|[^\s:,;&"'}\])][^\s,;&"'}\])]*)"#
        ),
        Replacement::Template("${name}[REDACTED]"),
    ),
    // A JSON Web Token, or the start of one.
    (
        r"\beyJ[A-Za-z0-9_-]{5,}(?:\.[A-Za-z0-9_-]*)*",
        Replacement::Template(REDACTED),
    ),
    // What a decoder of JSON repeats: `invalid type: string "x"` and ``unknown variant `x` ``. The
    // end that may be missing has a rule of its own: as an alternative of one rule, it would be
    // looked for again after every match, in quadratic time.
    (
        r"(?s)(?P<text>\binvalid (?:type|value): [a-z ]+)`.*`(?P<rest>, expected)",
        Replacement::Template("${text}[REDACTED]${rest}"),
    ),
    (
        r#"(?s)(?P<text>\binvalid (?:type|value): [a-z ]+)(?:"(?:[^"\\]|\\.)*"?|`[^`]*`?)"#,
        Replacement::Template("${text}[REDACTED]"),
    ),
    (
        r"(?s)(?P<text>\bunknown (?:variant|field) )`.*`(?P<rest>, (?:expected|there are))",
        Replacement::Template("${text}[REDACTED]${rest}"),
    ),
    (
        r"(?P<text>\bunknown (?:variant|field) )`[^`]*`?",
        Replacement::Template("${text}[REDACTED]"),
    ),
    // A row or a value that PostgreSQL repeats in its message, up to the end of the text.
    (
        r"(?s)(?P<text>\binvalid input (?:syntax|value) for [^:]+: |\bmalformed [a-z ]+ literal: |\bvalue out of range: |\binvalid byte sequence for encoding [^:]+: |\bJSON data, line \d+: |\bFailing row contains |\bKey \([^=]*\)=).*",
        Replacement::Template("${text}[REDACTED]"),
    ),
    (
        r#"(?s)(?P<text>\b(?i:value) |\bToken )".*"(?P<rest> is (?:out of range|invalid))"#,
        Replacement::Template("${text}[REDACTED]${rest}"),
    ),
    // The key of a session in the policy topic of the gateway.
    (
        r"(?P<key>\brevocation/session/)\S+",
        Replacement::Template("${key}[REDACTED]"),
    ),
    // A phone number in its international form.
    (
        r"(?P<before>^|[^0-9A-Za-z])(?:\+|%2[Bb])\d[\d ().-]{6,}\d",
        Replacement::Template("${before}[REDACTED]"),
    ),
    // Addresses of the network; IPv6 first, because it may end with an IPv4 address.
    (
        r"(?P<before>^|[^\w:.])(?P<address>[0-9A-Fa-f]*:[0-9A-Fa-f:]*:[0-9A-Fa-f]*(?:(?:\.\d{1,3}){3})?)(?P<prefix>/48)?",
        Replacement::Computed(network_of_v6),
    ),
    (
        r"(?P<address>\b\d{1,3}(?:\.\d{1,3}){3}\b)(?P<prefix>/24\b)?",
        Replacement::Computed(network_of_v4),
    ),
];

/// The patterns that a text needs because it was cut: these forms are known by their end, or have
/// spaces in them.
const CUT_RULES: [(&str, Replacement); 2] = [
    // A value that a decoder repeats.
    (
        r#"(?s)(?P<text>\binvalid (?:type|value): |\bunknown (?:variant|field) |\b(?i:value) "|\bToken ").*"#,
        Replacement::Template("${text}[REDACTED]"),
    ),
    // The start of a phone number.
    (
        r"(?:\+|%2[Bb])\d[\d ().-]*$",
        Replacement::Template(REDACTED),
    ),
];

/// The compiled patterns: the set tells in one pass whether a text needs any of them.
#[derive(Debug)]
struct Scrubber {
    any: RegexSet,
    rules: Vec<(Regex, Replacement)>,
}

impl Scrubber {
    fn compile(rules: &[(&str, Replacement)]) -> Result<Self, regex::Error> {
        let any = RegexSet::new(rules.iter().map(|(pattern, _)| pattern))?;
        let compiled: Result<_, regex::Error> = rules
            .iter()
            .map(|(pattern, by)| Ok((Regex::new(pattern)?, *by)))
            .collect();
        compiled.map(|rules| Self { any, rules })
    }

    fn scrub<'text>(&self, text: &'text str) -> Cow<'text, str> {
        if !self.any.is_match(text) {
            return Cow::Borrowed(text);
        }
        let mut scrubbed = text.to_owned();
        for (pattern, by) in &self.rules {
            let replaced = match by {
                Replacement::Template(template) => pattern.replace_all(&scrubbed, *template),
                Replacement::Computed(compute) => pattern.replace_all(&scrubbed, compute),
            };
            if let Cow::Owned(changed) = replaced {
                scrubbed = changed;
            }
        }
        Cow::Owned(scrubbed)
    }
}

static SCRUBBER: LazyLock<Option<Scrubber>> = LazyLock::new(|| Scrubber::compile(&RULES).ok());

static CUT_SCRUBBER: LazyLock<Option<Scrubber>> =
    LazyLock::new(|| Scrubber::compile(&CUT_RULES).ok());

/// `text` with every credential and every piece of personal data that has a known form replaced.
fn scrub(text: &str) -> Cow<'_, str> {
    scrub_with(SCRUBBER.as_ref(), text)
}

/// Without a scrubber nothing is written: the log loses a text, never a secret.
fn scrub_with<'text>(scrubber: Option<&Scrubber>, text: &'text str) -> Cow<'text, str> {
    scrubber.map_or(Cow::Borrowed(REDACTED), |scrubber| scrubber.scrub(text))
}

/// `text` with every known form replaced, shortened to [`MAX_TEXT`] characters.
///
/// The patterns read at most `MAX_SCRUBBED` characters. A credential that is cut may have no known
/// form any more, so the cut takes the whole last word, and a value that a decoder repeats goes away
/// up to the cut.
#[must_use]
pub fn clean(text: &str) -> String {
    let Some(start) = start_of(text, MAX_SCRUBBED) else {
        return shortened(&scrub(text));
    };
    let words = start.trim_end_matches(|character: char| !character.is_whitespace());
    let kept = scrub_with(CUT_SCRUBBER.as_ref(), words);
    let scrubbed = scrub(&kept);
    start_of(&scrubbed, MAX_TEXT)
        .map_or_else(|| format!("{scrubbed}…"), |start| format!("{start}…"))
}

fn shortened(text: &str) -> String {
    start_of(text, MAX_TEXT).map_or_else(|| text.to_owned(), |start| format!("{start}…"))
}

/// The first `limit` characters of a longer `text`; `None` when it is not longer.
fn start_of(text: &str, limit: usize) -> Option<&str> {
    let (end, _) = text.char_indices().nth(limit)?;
    text.get(..end)
}

/// The network of an IPv4 address: its first three bytes.
#[must_use]
pub fn ipv4_network(address: Ipv4Addr) -> String {
    let [first, second, third, _host] = address.octets();
    format!("{first}.{second}.{third}.0/24")
}

/// The network of an IPv6 address: its first three groups. The address of an IPv4 host in IPv6 form
/// gives the network of the IPv4 address.
#[must_use]
pub fn ipv6_network(address: Ipv6Addr) -> String {
    if let Some(address) = address.to_ipv4_mapped() {
        return ipv4_network(address);
    }
    let [first, second, third, ..] = address.segments();
    format!("{}/48", Ipv6Addr::new(first, second, third, 0, 0, 0, 0, 0))
}

fn network_of_v4(found: &Captures<'_>) -> String {
    let text = &found["address"];
    match text.parse::<Ipv4Addr>() {
        Ok(address) if !address.is_loopback() && !address.is_unspecified() => ipv4_network(address),
        _ => found[0].to_owned(),
    }
}

fn network_of_v6(found: &Captures<'_>) -> String {
    let text = &found["address"];
    // `2001:db8::1: refused`: the last colon belongs to the sentence.
    let (text, colon) = match text.strip_suffix(':') {
        Some(shorter) if !shorter.ends_with(':') => (shorter, ":"),
        _ => (text, ""),
    };
    match text.parse::<Ipv6Addr>() {
        Ok(address) if !address.is_loopback() && !address.is_unspecified() => {
            format!("{}{}{colon}", &found["before"], ipv6_network(address))
        }
        _ => found[0].to_owned(),
    }
}

#[cfg(test)]
mod tests;
