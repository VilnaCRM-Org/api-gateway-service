//! The values a label may hold.
//!
//! A label value is a short word. Anything else is rendered as [`REJECTED`], so that no credential,
//! cookie, document, concrete path, subject id or IP address can reach the exposition, whatever an
//! event carries in a field that a metric names as a label.

/// What a value that is not a short word is rendered as.
pub const REJECTED: &str = "invalid";

/// What a label that the event does not carry is rendered as.
pub const ABSENT: &str = "unknown";

/// The longest label value: a hexadecimal digest of 32 bytes fits, a bearer token does not.
const LONGEST: usize = 64;

/// The lengths of the groups of a hyphenated UUID.
const UUID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

/// The value of a label: `raw` when it is a short word, [`REJECTED`] otherwise.
///
/// A short word is 1 to 64 ASCII letters, digits, `_` or `-` that is not a UUID. The dot, the slash,
/// the colon, the equals sign and the space are outside the set, which leaves no room for a path, a
/// host or address, a cookie pair, a token or a document.
#[must_use]
pub fn safe(raw: &str) -> String {
    word(raw).to_owned()
}

/// [`safe`] without a copy: `raw` itself when it is a short word, [`REJECTED`] otherwise.
#[must_use]
pub fn word(raw: &str) -> &str {
    if is_word(raw) && !is_uuid(raw) {
        raw
    } else {
        REJECTED
    }
}

fn is_word(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= LONGEST
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Whether `raw` has the shape of a UUID, such as the id of a subject.
fn is_uuid(raw: &str) -> bool {
    raw.split('-').map(str::len).eq(UUID_GROUPS)
        && raw
            .bytes()
            .all(|byte| byte == b'-' || byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests;
