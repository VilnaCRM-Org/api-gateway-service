use std::time::{Duration, SystemTime};

use axum::extract::FromRequestParts as _;
use axum::http::request::Parts;
use axum::http::{HeaderValue, Request};
use iam_domain::{
    AccessToken, AccessTokenParts, EntityVersion, IdempotencyKey, SubjectId, TokenId,
    TokenIdentity, WriteMode,
};
use rstest::rstest;
use shared_application::http::{TYPE_BLANK, TYPE_VALIDATION_FAILED, Violation};
use shared_domain::Uuid;

use super::{
    CallerPrincipal, IDEMPOTENCY_KEY, IdempotencyKeyHeader, IdempotentWriteHeaders, IfMatchHeader,
    PREFER, PreferWaitChoice, PreferWaitHeader, VersionedWriteHeaders,
};
use crate::principal::Principal;

fn parts(headers: &[(&str, HeaderValue)]) -> Parts {
    let mut builder = Request::builder();
    for (name, value) in headers {
        builder = builder.header(*name, value.clone());
    }
    builder.body(()).unwrap().into_parts().0
}

fn text(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).unwrap()
}

#[test]
fn the_idempotency_key_header_is_named_like_the_specification() {
    assert_eq!(IDEMPOTENCY_KEY.as_str(), "idempotency-key");
}

#[tokio::test]
async fn a_request_without_an_idempotency_key_has_none() {
    let mut parts = parts(&[]);

    let header = IdempotencyKeyHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap();

    assert_eq!(header, IdempotencyKeyHeader(None));
}

#[tokio::test]
async fn a_valid_idempotency_key_is_extracted() {
    let mut parts = parts(&[("Idempotency-Key", text("retry-7f3a"))]);

    let header = IdempotencyKeyHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap();

    assert_eq!(
        header,
        IdempotencyKeyHeader(Some(IdempotencyKey::new("retry-7f3a").unwrap()))
    );
}

#[rstest]
#[case::empty(text(""))]
#[case::with_a_space(text("retry key"))]
#[case::too_long(text(&"k".repeat(256)))]
#[case::not_visible_ascii(HeaderValue::from_bytes(b"retry-\xff").unwrap())]
#[tokio::test]
async fn an_invalid_idempotency_key_is_the_422_problem_naming_the_key(#[case] value: HeaderValue) {
    let mut parts = parts(&[("idempotency-key", value)]);

    let problem = IdempotencyKeyHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 422);
    assert_eq!(problem.r#type, TYPE_VALIDATION_FAILED);
    assert_eq!(
        problem.violations,
        vec![Violation {
            property_path: "idempotencyKey".to_owned(),
            message: "This value must contain between 1 and 255 visible ASCII characters."
                .to_owned(),
            code: "format".to_owned(),
        }]
    );
}

#[rstest]
#[case::one("\"1\"", 1)]
#[case::many("\"4096\"", 4096)]
#[case::largest("\"9223372036854775807\"", i64::MAX)]
#[tokio::test]
async fn a_strong_etag_in_if_match_is_its_entity_version(
    #[case] value: &str,
    #[case] version: i64,
) {
    let mut parts = parts(&[("If-Match", text(value))]);

    let header = IfMatchHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap();

    assert_eq!(header, IfMatchHeader(EntityVersion::new(version).unwrap()));
}

#[tokio::test]
async fn an_update_without_if_match_is_the_428_problem() {
    let mut parts = parts(&[]);

    let problem = IfMatchHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 428);
    assert_eq!(problem.title, "Precondition Required");
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The request must name the version it changes.")
    );
}

#[rstest]
#[case::unquoted(text("4"))]
#[case::weak(text("W/\"4\""))]
#[case::open_quote(text("\"4"))]
#[case::close_quote(text("4\""))]
#[case::empty_tag(text("\"\""))]
#[case::zero(text("\"0\""))]
#[case::negative(text("\"-1\""))]
#[case::plus_sign(text("\"+4\""))]
#[case::leading_zero(text("\"04\""))]
#[case::too_large(text("\"9223372036854775808\""))]
#[case::letters(text("\"abc\""))]
#[case::list(text("\"4\", \"5\""))]
#[case::any(text("*"))]
#[case::not_visible_ascii(HeaderValue::from_bytes(b"\"4\xff\"").unwrap())]
#[tokio::test]
async fn an_if_match_that_is_no_version_etag_is_the_412_problem(#[case] value: HeaderValue) {
    let mut parts = parts(&[("if-match", value)]);

    let problem = IfMatchHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 412);
    assert_eq!(problem.title, "Precondition Failed");
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The request names a version that is not the current version.")
    );
}

fn principal() -> Principal {
    Principal::from(TokenIdentity::from(&AccessToken::new(AccessTokenParts {
        subject: SubjectId::User(Uuid::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ab").unwrap()),
        session: None,
        token_id: TokenId::new("jti-1").unwrap(),
        roles: Vec::new(),
        issued_at: SystemTime::UNIX_EPOCH,
        expires_at: SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_mins(15))
            .unwrap(),
    })))
}

#[tokio::test]
async fn the_principal_of_the_request_is_the_caller() {
    let mut parts = parts(&[]);
    parts.extensions.insert(principal());

    let caller = CallerPrincipal::from_request_parts(&mut parts, &())
        .await
        .unwrap();

    assert_eq!(caller, CallerPrincipal(principal()));
}

#[tokio::test]
async fn a_request_without_a_principal_is_the_401_problem() {
    let mut parts = parts(&[]);

    let problem = CallerPrincipal::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 401);
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("A valid bearer token is required.")
    );
}

#[tokio::test]
async fn the_update_headers_hold_the_version_and_the_key() {
    let mut with_key = parts(&[
        ("If-Match", text("\"3\"")),
        ("Idempotency-Key", text("rename")),
    ]);
    let mut without_key = parts(&[("If-Match", text("\"3\""))]);

    let with_key = VersionedWriteHeaders::from_request_parts(&mut with_key, &())
        .await
        .unwrap();
    let without_key = VersionedWriteHeaders::from_request_parts(&mut without_key, &())
        .await
        .unwrap();

    assert_eq!(with_key.expected, EntityVersion::new(3).unwrap());
    assert_eq!(with_key.key, Some(IdempotencyKey::new("rename").unwrap()));
    assert_eq!(without_key.key, None);
}

#[tokio::test]
async fn the_update_headers_refuse_a_missing_version_before_an_invalid_key() {
    let mut parts = parts(&[("Idempotency-Key", text("not valid"))]);

    let problem = VersionedWriteHeaders::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 428);
}

#[tokio::test]
async fn the_update_headers_refuse_an_invalid_key() {
    let mut parts = parts(&[
        ("If-Match", text("\"3\"")),
        ("Idempotency-Key", text("not valid")),
    ]);

    let problem = VersionedWriteHeaders::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 422);
}

#[test]
fn the_prefer_header_is_named_like_the_specification() {
    assert_eq!(PREFER.as_str(), "prefer");
}

#[rstest]
#[case(&[], WriteMode::Published)]
#[case(&[("Prefer", "wait=propagated")], WriteMode::Propagated)]
#[case(&[("Prefer", "WAIT=PROPAGATED")], WriteMode::Propagated)]
#[case(&[("Prefer", "wait=published")], WriteMode::Published)]
#[case(&[("Prefer", "respond-async, wait=Published")], WriteMode::Published)]
#[case(&[("Prefer", "return=minimal"), ("Prefer", "wait=\"published\"; x=1")], WriteMode::Published)]
#[tokio::test]
async fn a_supported_wait_preference_gives_its_mode(
    #[case] headers: &[(&str, &str)],
    #[case] expected: WriteMode,
) {
    let headers: Vec<(&str, HeaderValue)> = headers
        .iter()
        .map(|(name, value)| (*name, text(value)))
        .collect();
    let mut parts = parts(&headers);

    let header = PreferWaitHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap();

    assert_eq!(header, PreferWaitHeader(expected));
}

#[rstest]
#[case("wait=eventually", "write_mode", "published")]
#[tokio::test]
async fn an_unknown_wait_preference_is_a_validation_problem(
    #[case] value: &str,
    #[case] code: &str,
    #[case] named: &str,
) {
    let mut parts = parts(&[("Prefer", text(value))]);

    let problem = PreferWaitHeader::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.r#type, TYPE_VALIDATION_FAILED);
    assert_eq!(problem.violations.len(), 1);
    assert_eq!(problem.violations[0].property_path, "prefer");
    assert_eq!(problem.violations[0].code, code);
    assert!(problem.violations[0].message.contains(named));
}

#[rstest]
#[case(&[], None)]
#[case(&[("Prefer", "wait=published")], Some(WriteMode::Published))]
#[case(&[("Prefer", "wait=propagated")], Some(WriteMode::Propagated))]
#[tokio::test]
async fn the_wait_choice_is_none_when_the_request_names_no_mode(
    #[case] headers: &[(&str, &str)],
    #[case] expected: Option<WriteMode>,
) {
    let headers: Vec<(&str, HeaderValue)> = headers
        .iter()
        .map(|(name, value)| (*name, text(value)))
        .collect();
    let mut parts = parts(&headers);

    let choice = PreferWaitChoice::from_request_parts(&mut parts, &())
        .await
        .unwrap();

    assert_eq!(choice, PreferWaitChoice(expected));
}

#[tokio::test]
async fn the_wait_choice_refuses_an_unknown_mode() {
    let mut parts = parts(&[("Prefer", text("wait=eventually"))]);

    let problem = PreferWaitChoice::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.violations[0].code, "write_mode");
}

#[tokio::test]
async fn the_mode_of_the_request_is_recorded_for_the_commit() {
    let mut parts = parts(&[("Prefer", text("wait=propagated"))]);

    let recorded = crate::write_mode_request::scoped(async {
        PreferWaitHeader::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        crate::write_mode_request::requested()
    })
    .await;

    assert_eq!(recorded, Some(WriteMode::Propagated));
}

#[tokio::test]
async fn the_idempotent_write_headers_carry_the_key_and_record_the_requested_mode() {
    let mut named = parts(&[
        ("Idempotency-Key", text("retire-1")),
        ("Prefer", text("wait=published")),
    ]);
    let mut unnamed = parts(&[]);

    let (headers, recorded) = crate::write_mode_request::scoped(async {
        let headers = IdempotentWriteHeaders::from_request_parts(&mut named, &())
            .await
            .unwrap();
        (headers, crate::write_mode_request::requested())
    })
    .await;
    let without = crate::write_mode_request::scoped(async {
        let headers = IdempotentWriteHeaders::from_request_parts(&mut unnamed, &())
            .await
            .unwrap();
        (headers, crate::write_mode_request::requested())
    })
    .await;

    assert_eq!(headers.key, Some(IdempotencyKey::new("retire-1").unwrap()));
    assert_eq!(recorded, Some(WriteMode::Published));
    assert_eq!(without.0.key, None);
    assert_eq!(without.1, None);
}

#[tokio::test]
async fn the_idempotent_write_headers_refuse_an_invalid_key() {
    let mut parts = parts(&[("Idempotency-Key", text("not valid"))]);

    let problem = IdempotentWriteHeaders::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.status, 422);
}

#[tokio::test]
async fn the_idempotent_write_headers_refuse_an_unknown_mode() {
    let mut parts = parts(&[("Prefer", text("wait=never"))]);

    let problem = IdempotentWriteHeaders::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();

    assert_eq!(problem.violations[0].code, "write_mode");
}
