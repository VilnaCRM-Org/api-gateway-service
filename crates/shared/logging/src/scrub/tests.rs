use std::borrow::Cow;

use rstest::rstest;

use super::{
    MAX_SCRUBBED, MAX_TEXT, REDACTED, Replacement, Scrubber, clean, scrub, scrub_with, start_of,
};

#[rstest]
// The user and the password of a URL.
#[case(
    "postgres://app:hunter2@db:5432/app",
    "postgres://[REDACTED]@db:5432/app"
)]
#[case("redis://:hunter2@cache:6379", "redis://[REDACTED]@cache:6379")]
#[case("amqp://app:hu@nt/er2@mq", "amqp://[REDACTED]@mq")]
#[case("https://token@host/path", "https://[REDACTED]@host/path")]
// Query strings.
#[case("GET /users?name=John&x=1 failed", "GET /users?[REDACTED] failed")]
#[case("http://host/a?token failed", "http://host/a?[REDACTED] failed")]
#[case("the query ?q=John", "the query ?[REDACTED]")]
#[case("why? because", "why? because")]
// Headers.
#[case("Authorization: Digest abc, x=y", "Authorization: [REDACTED]")]
#[case("proxy-authorization=abc", "proxy-authorization=[REDACTED]")]
#[case("cookie: a=\"b\"; c=d\nnext", "cookie: [REDACTED]\nnext")]
#[case("Set-Cookie: sid=1", "Set-Cookie: [REDACTED]")]
#[case("user-agent: curl/8", "user-agent: [REDACTED]")]
#[case("X-Forwarded-For: 203.0.113.9", "X-Forwarded-For: [REDACTED]")]
#[case("by Mozilla/5.0 (X11; Linux) Gecko", "by [REDACTED]")]
#[case("sent Bearer abcdefgh.ij-k", "sent Bearer [REDACTED]")]
#[case("Basic dXNlcjpwYXNz=", "Basic [REDACTED]")]
#[case("a bearer token", "a bearer token")]
#[case(
    "the record of revocation/session/s-1 was lost",
    "the record of revocation/session/[REDACTED] was lost"
)]
// Named values.
#[case("password=hunter2 next", "password=[REDACTED] next")]
#[case(
    "host=db password='hun ter2' user=x",
    "host=db password=[REDACTED] user=x"
)]
#[case(
    r#"{"password":"hun\"ter2","a":1}"#,
    r#"{"password":[REDACTED],"a":1}"#
)]
#[case(
    r#"Login { password: "hunter2", a: 1 }"#,
    "Login { password: [REDACTED], a: 1 }"
)]
#[case("password: hunter2", "password: [REDACTED]")]
#[case("access_token=abc&x=1", "access_token=[REDACTED]&x=1")]
#[case(r#"first_name: "John""#, "first_name: [REDACTED]")]
#[case("invalid token: expired", "invalid token: [REDACTED]")]
#[case("session_id: s-1, a: 1", "session_id: [REDACTED], a: 1")]
#[case("the session id:s-1", "the session id:[REDACTED]")]
#[case("x-api-key: abc", "x-api-key: [REDACTED]")]
#[case("authorization: abc", "authorization: [REDACTED]")]
#[case("cookies: a", "cookies: [REDACTED]")]
#[case("email: John", "email: [REDACTED]")]
#[case(r#"token:"a b" next"#, "token:[REDACTED] next")]
#[case(
    r#"User { first_name: Some("John Doe"), age: 1 }"#,
    "User { first_name: [REDACTED]), age: 1 }"
)]
#[case("password=:hunter2", "password=[REDACTED]")]
#[case("in iam::token::kind", "in iam::token::kind")]
#[case("password=[REDACTED] next", "password=[REDACTED] next")]
// What PostgreSQL repeats.
#[case(
    r#"invalid input syntax for type uuid: "John""#,
    "invalid input syntax for type uuid: [REDACTED]"
)]
#[case("Key (email)=(John) already exists.", "Key (email)=[REDACTED]")]
#[case(
    "Key (lower(email))=(John\nDoe) already exists.",
    "Key (lower(email))=[REDACTED]"
)]
#[case(
    r#"invalid input value for enum "Kind": "John""#,
    r#"invalid input value for enum "Kind": [REDACTED]"#
)]
#[case(
    r#"malformed array literal: "John""#,
    "malformed array literal: [REDACTED]"
)]
#[case(
    r#"date/time field value out of range: "John""#,
    "date/time field value out of range: [REDACTED]"
)]
#[case(
    r#"value "3 "80" 5" is out of range for type integer"#,
    "value [REDACTED] is out of range for type integer"
)]
#[case(
    r#"invalid byte sequence for encoding "UTF8": 0x4a 0x6f"#,
    r#"invalid byte sequence for encoding "UTF8": [REDACTED]"#
)]
#[case(r#"Token "John" is invalid."#, "Token [REDACTED] is invalid.")]
#[case("JSON data, line 1: {John", "JSON data, line 1: [REDACTED]")]
#[case("Failing row contains (1, John).", "Failing row contains [REDACTED]")]
#[case(
    r#"duplicate key value violates unique constraint "users_key""#,
    r#"duplicate key value violates unique constraint "users_key""#
)]
// What a decoder of JSON repeats.
#[case(
    r#"invalid type: string "John \"D\" Doe", expected u32 at line 1"#,
    "invalid type: string [REDACTED], expected u32 at line 1"
)]
#[case(
    "invalid value: integer `380501234567`, expected u8",
    "invalid value: integer [REDACTED], expected u8"
)]
#[case(
    "invalid type: floating point `1.5",
    "invalid type: floating point [REDACTED]"
)]
#[case(
    "invalid type: map, expected a string",
    "invalid type: map, expected a string"
)]
#[case(
    "unknown variant `John`Doe`, expected `a` or `b`",
    "unknown variant [REDACTED], expected `a` or `b`"
)]
#[case(
    "unknown variant `John`, there are no variants",
    "unknown variant [REDACTED], there are no variants"
)]
#[case("unknown field `John", "unknown field [REDACTED]")]
#[case("missing field `id` at line 1", "missing field `id` at line 1")]
// E-mail addresses with every character that a service accepts.
#[case("mail to john.doe+x@example.com.", "mail to [REDACTED].")]
#[case("o'brien@example.com", "[REDACTED]")]
#[case("a.!#$%&'*+/=?^_`{|}~-z@example.com", "[REDACTED]")]
#[case("john%40example.com", "[REDACTED]")]
#[case("Іван@приклад.укр", "[REDACTED]")]
#[case("root@localhost", "[REDACTED]")]
#[case(
    "GET /users?x=1&email=john@example.com&name=John now",
    "GET [REDACTED] now"
)]
#[case("at @ sign", "at @ sign")]
// Phone numbers.
#[case("call +380501234567 now", "call [REDACTED] now")]
#[case("+38 (050) 123-45-67", "[REDACTED]")]
#[case("tel=%2B380501234567", "tel=[REDACTED]")]
#[case("version 1.2.3+20261228", "version 1.2.3+20261228")]
#[case("at 10:00:00+04:00", "at 10:00:00+04:00")]
#[case("offset 380501234567", "offset 380501234567")]
// Addresses of the network.
#[case("peer 203.0.113.9:443 left", "peer 203.0.113.0/24:443 left")]
#[case("203.0.113.0/24", "203.0.113.0/24")]
#[case("on 127.0.0.1:8081 and 0.0.0.0", "on 127.0.0.1:8081 and 0.0.0.0")]
#[case("999.1.1.1", "999.1.1.1")]
#[case("peer 2001:db8:1:2::9 left", "peer 2001:db8:1::/48 left")]
#[case("[2001:db8:1:2::9]:443", "[2001:db8:1::/48]:443")]
#[case("2001:db8:1:2::9: refused", "2001:db8:1::/48: refused")]
#[case("2001:db8:1:2:: left", "2001:db8:1::/48 left")]
#[case("2001:db8:1::/48", "2001:db8:1::/48")]
#[case("::ffff:203.0.113.9", "203.0.113.0/24")]
#[case("on [::1]:80 and [::]:81", "on [::1]:80 and [::]:81")]
#[case("at 10:20:30 in iam::access::b", "at 10:20:30 in iam::access::b")]
// Nothing to hide.
#[case("the outbox could not be read", "the outbox could not be read")]
fn a_known_form_is_replaced_and_the_rest_stays(#[case] text: &str, #[case] scrubbed: &str) {
    assert_eq!(scrub(text), scrubbed);
    assert_eq!(scrub(scrubbed), scrubbed, "scrubbing twice changes nothing");
}

/// The first or the last line of a key file, put together so that no file holds the frame of a key.
fn key_line(edge: &str, kind: &str) -> String {
    let dashes = "-".repeat(5);
    format!("{dashes}{edge} {kind}{dashes}")
}

#[rstest]
#[case("RSA PRIVATE KEY")]
#[case("PRIVATE KEY")]
fn a_private_key_is_replaced_up_to_its_end_or_the_end_of_the_text(#[case] kind: &str) {
    let (begin, end) = (key_line("BEGIN", kind), key_line("END", kind));

    let whole = format!("key {begin}\nabc\n{end} end");
    assert_eq!(scrub(&whole), "key [REDACTED] end");
    assert_eq!(scrub(&format!("{begin}\nabc")), "[REDACTED]");
}

#[test]
fn a_token_is_replaced_whole_and_when_it_is_cut() {
    let token = ["eyJ", "hbGciOi", ".", "eyJ", "zdWIi", ".", "c2ln"];

    let whole = format!("jwt {} end", token.concat());
    let cut = format!("cut {}", token[..2].concat());

    assert_eq!(scrub(&whole), "jwt [REDACTED] end");
    assert_eq!(scrub(&cut), "cut [REDACTED]");
}

#[test]
fn a_clean_text_is_not_copied() {
    assert!(matches!(scrub("listening"), Cow::Borrowed("listening")));
}

#[test]
fn a_long_text_is_scrubbed_before_it_is_cut() {
    let fits = "é".repeat(MAX_TEXT);
    assert_eq!(clean(&fits), fits);

    let cut = clean(&format!("{}{}", "a ".repeat(MAX_TEXT), "x"));
    assert_eq!(cut.chars().count(), MAX_TEXT + 1);
    assert!(cut.ends_with(" …"));

    // The address begins before the end and would have lost its domain by a cut first.
    let text = format!("{} john@example.com", "a".repeat(MAX_TEXT - 6));
    assert!(!clean(&text).contains("john"));
}

/// A client chooses the length of some texts, so the patterns may not see all of one.
#[test]
fn the_patterns_read_a_bounded_part_of_a_text() {
    let long = "unknown field `x` ".repeat(100_000);

    let start = start_of(&long, MAX_SCRUBBED).unwrap();

    assert_eq!(start.chars().count(), MAX_SCRUBBED);
    assert_eq!(clean(&long), "unknown field [REDACTED]…");
    assert_eq!(start_of("ab", 2), None);
}

#[rstest]
// The last word may be half a credential.
#[case::address("a {} john.hunter@example.com", "hunter")]
#[case::phone("{} +1 202 555 0123", "+1")]
// Without its end, no rule tells how long a repeated value is.
#[case::type_error("{} invalid type: string `a`b hunter2 ` c, expected u8", "hunter")]
#[case::field("{} unknown field `a`b hunter2 `, expected x", "hunter")]
#[case::number("{} Value \"a hunter2 b\" is out of range", "hunter")]
#[case::json("{} Token \"a hunter2 b\" is invalid", "hunter")]
fn a_cut_leaves_no_part_of_a_value(#[case] text: &str, #[case] secret: &str) {
    // Every place that the cut can have in the last 60 characters.
    for shift in 0..60 {
        let filler = "+ ".repeat(MAX_SCRUBBED.saturating_sub(shift) / 2);
        // The filler goes away with the words before it, so that the end is what is written.
        let head = format!("password: \"{filler}\" ");
        let text = format!("{}{}", text.replace("{}", &head), " end".repeat(20));

        assert!(!clean(&text).contains(secret), "{shift}: {}", clean(&text));
    }
}

#[test]
fn a_long_text_of_one_word_is_not_written() {
    assert_eq!(clean(&"a".repeat(MAX_SCRUBBED + 1)), "…");
    assert_eq!(clean(&format!("a b{}", "c".repeat(MAX_SCRUBBED))), "a …");
}

#[test]
fn nothing_is_written_without_a_scrubber() {
    assert!(Scrubber::compile(&[("(", Replacement::Template(""))]).is_err());
    assert_eq!(scrub_with(None, "text"), REDACTED);
}
