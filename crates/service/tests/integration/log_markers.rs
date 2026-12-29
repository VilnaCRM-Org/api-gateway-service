//! Finds personal data and credentials in the log of a process, and failures that say too little.
//! The same file in every Rust service.
//!
//! A test gives every secret or personal value a marker that exists nowhere else, sends it to the
//! real binary and hands the log to [`leaks`]. A marker is found as it is, percent-encoded, in
//! base64 at any position, and as SHA-256, whole or as a short prefix.

use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// How many hexadecimal characters of a digest are enough to follow one person or credential.
const DIGEST_PREFIX: usize = 8;

/// The fields that every line has.
const ON_EVERY_LINE: [&str; 7] = [
    "timestamp",
    "level",
    "service",
    "release",
    "environment",
    "target",
    "message",
];

/// The fields that every failure has.
const ON_EVERY_FAILURE: [&str; 3] = ["operation", "dependency", "error.kind"];

/// A value that no log may show, with the name that a failing test prints instead of it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Marker(pub(crate) &'static str, pub(crate) &'static str);

impl Marker {
    /// The forms that the value may leak in, each with its name.
    fn forms(self) -> Vec<(&'static str, String)> {
        let value = self.1;
        let digest = Sha256::digest(value.as_bytes());
        let mut forms = vec![
            ("text", value.to_lowercase()),
            (
                "percent-encoded text",
                percent_encoded(value).to_lowercase(),
            ),
            (
                "form-encoded text",
                percent_encoded(value).replace("%20", "+").to_lowercase(),
            ),
            ("SHA-256", prefix(&hexadecimal(&digest))),
            ("SHA-256 in base64", prefix(&STANDARD.encode(digest))),
            ("SHA-256 in base64url", prefix(&URL_SAFE.encode(digest))),
        ];
        for before in 0..3 {
            forms.push(("base64", inside_base64(&STANDARD, value, before)));
            forms.push(("base64", inside_base64(&URL_SAFE, value, before)));
        }
        // A form that looks like the one before it says nothing new.
        let mut seen = HashSet::new();
        forms.retain(|(_, form)| seen.insert(form.clone()));
        forms
    }
}

fn hexadecimal(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .filter_map(|half| char::from_digit(u32::from(half), 16))
        .collect()
}

fn prefix(digest: &str) -> String {
    digest.chars().take(DIGEST_PREFIX).collect()
}

/// `value` with every byte but letters and digits as `%XX`.
fn percent_encoded(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// The characters that `value` alone decides when `before` other bytes stand before it.
fn inside_base64<E: base64::Engine>(engine: &E, value: &str, before: usize) -> String {
    let mut bytes = vec![0_u8; before];
    bytes.extend(value.bytes());
    let encoded = engine.encode(&bytes);
    let first = before.saturating_mul(8).div_ceil(6);
    let end = bytes.len().saturating_mul(8).div_euclid(6);
    encoded.chars().take(end).skip(first).collect()
}

/// Every text of `value`: names of fields, texts and numbers.
fn texts(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                found.push(name.clone());
                texts(field, found);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| texts(item, found)),
        Value::String(text) => found.push(text.clone()),
        Value::Null | Value::Bool(_) | Value::Number(_) => found.push(value.to_string()),
    }
}

/// One sentence per marker that `lines` show in any form. The sentence never repeats the marker.
pub(crate) fn leaks(markers: &[Marker], lines: &[Value]) -> Vec<String> {
    let mut found = Vec::new();
    for line in lines {
        let mut shown = Vec::new();
        texts(line, &mut shown);
        for marker in markers {
            found.extend(
                marker
                    .forms()
                    .iter()
                    .filter(|(_, form)| shown.iter().any(|text| shows(text, form)))
                    .map(|(name, _)| {
                        format!("the {} leaks as {name} in {:?}", marker.0, line["message"])
                    }),
            );
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Whether `text` holds `form` as it is or, for the forms in lower case, in any case.
fn shows(text: &str, form: &str) -> bool {
    text.contains(form) || text.to_lowercase().contains(form)
}

/// One sentence per line that lacks a common field, and per failure that does not say what was
/// done, with what, and why it failed.
pub(crate) fn unclear(lines: &[Value]) -> Vec<String> {
    let mut found = Vec::new();
    for line in lines {
        let is_failure = line["level"] == "ERROR" || !line["error"].is_null();
        let wanted = ON_EVERY_LINE
            .iter()
            .chain(ON_EVERY_FAILURE.iter().filter(|_| is_failure));
        found.extend(
            wanted
                .filter(|name| line[**name].as_str().is_none_or(str::is_empty))
                .map(|name| format!("{name} is missing in {line}")),
        );
    }
    found
}

/// The `(operation, dependency, error.kind)` of every failure of `lines`.
pub(crate) fn failures(lines: &[Value]) -> Vec<(&str, &str, &str)> {
    lines
        .iter()
        .filter_map(|line| {
            Some((
                line["operation"].as_str()?,
                line["dependency"].as_str()?,
                line["error.kind"].as_str()?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    const SECRET: Marker = Marker("e-mail", "Mark er+7f3a@leak.example");

    fn digest() -> String {
        hexadecimal(&Sha256::digest(SECRET.1.as_bytes()))
    }

    /// The deliberate leaks: each line shows the marker in one form, and each must be found.
    #[rstest]
    #[case::text(format!("mail to {} failed", SECRET.1), "text")]
    #[case::other_case(SECRET.1.to_uppercase(), "text")]
    #[case::percent("/a?mail=Mark%20er%2B7f3a%40leak.example".to_owned(), "percent-encoded text")]
    #[case::lower_percent("Mark%20er%2b7f3a%40leak.example".to_owned(), "percent-encoded text")]
    #[case::form("mail=Mark+er%2B7f3a%40leak.example&x=1".to_owned(), "form-encoded text")]
    #[case::digest(digest(), "SHA-256")]
    #[case::upper_digest(digest().to_uppercase(), "SHA-256")]
    #[case::digest_prefix(prefix(&digest()), "SHA-256")]
    #[case::base64_digest(STANDARD.encode(Sha256::digest(SECRET.1)), "SHA-256 in base64")]
    #[case::base64(STANDARD.encode(SECRET.1), "base64")]
    #[case::base64_after_one(STANDARD.encode(format!("a{}b", SECRET.1)), "base64")]
    #[case::base64_after_two(STANDARD.encode(format!("ab{}cd", SECRET.1)), "base64")]
    #[case::base64_of_a_pair(URL_SAFE.encode(format!("user:{}", SECRET.1)), "base64")]
    fn a_deliberate_leak_is_found_in_every_form(#[case] leak: String, #[case] form: &str) {
        for line in [
            json!({ "message": "m", "error": leak }),
            json!({ "message": "m", "span": { "deep": [leak] } }),
            json!({ "message": "m", leak: 1 }),
        ] {
            let found = leaks(&[SECRET], &[line]);

            assert!(
                found.contains(&format!("the e-mail leaks as {form} in String(\"m\")")),
                "{found:?}"
            );
            assert!(!found.concat().contains(SECRET.1), "the report leaks");
        }
    }

    #[test]
    fn a_clean_line_has_no_leak() {
        let line = json!({
            "message": "mail to [REDACTED] failed",
            "error": "Mark was refused at leak.example",
            "event_id": "0198c1f2-4a6b-7c3d-8e9f-001122334455",
            "count": 12,
            "metric": true,
        });

        assert_eq!(leaks(&[SECRET], &[line]), Vec::<String>::new());
    }

    fn line() -> Value {
        json!({
            "timestamp": "t", "level": "INFO", "service": "s", "release": "r",
            "environment": "test", "target": "t", "message": "m",
        })
    }

    #[test]
    fn a_line_without_a_common_field_is_unclear() {
        let mut nameless = line();
        nameless["service"] = json!("");

        assert_eq!(unclear(&[line()]), Vec::<String>::new());
        assert!(unclear(&[nameless])[0].starts_with("service is missing in "));
    }

    #[rstest]
    #[case("level", "ERROR")]
    #[case("error", "refused")]
    fn a_failure_without_its_three_fields_is_unclear(#[case] name: &str, #[case] value: &str) {
        let mut failure = line();
        failure[name] = json!(value);

        assert_eq!(unclear(std::slice::from_ref(&failure)).len(), 3);
        assert_eq!(failures(std::slice::from_ref(&failure)), []);
        for (field, text) in [
            ("operation", "a.b"),
            ("dependency", "database"),
            ("error.kind", "timeout"),
        ] {
            failure[field] = json!(text);
        }
        assert_eq!(
            unclear(std::slice::from_ref(&failure)),
            Vec::<String>::new()
        );
        assert_eq!(failures(&[failure]), [("a.b", "database", "timeout")]);
    }
}
