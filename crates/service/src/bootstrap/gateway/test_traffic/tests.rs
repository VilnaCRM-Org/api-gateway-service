use std::sync::atomic::{AtomicU32, Ordering};

use rstest::rstest;
use shared_domain::Uuid;

use super::*;

const VERIFY: &str = "verify-token";
const VERIFY_OLD: &str = "verify-token-before";
const QA_SHADOW: &str = "qa-shadow-token";
const QA_SYNTHETIC: &str = "qa-synthetic-token";
const ACCOUNT: &str = "3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a";

fn hex(token: &str) -> String {
    let bytes = Sha256::digest(token.as_bytes());
    let digits: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    digits.concat()
}

fn document() -> String {
    serde_json::json!({
        "tokens": {
            "verify-shadow": {"current": hex(VERIFY), "previous": hex(VERIFY_OLD)},
            "qa-agents-shadow": {"current": hex(QA_SHADOW), "previous": ""},
            "qa-agents-synthetic": {"current": hex(QA_SYNTHETIC)},
        },
        "syntheticAccounts": {"users": [format!("user:{ACCOUNT}"), "service:robot"]},
    })
    .to_string()
}

/// A file of one test, removed with it.
struct Written(PathBuf);

impl Written {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.0));
    }
}

fn written(text: &str) -> Written {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!("test-traffic-{}-{number}.json", std::process::id());
    let file = Written(std::env::temp_dir().join(name));
    std::fs::write(file.path(), text).unwrap();
    file
}

fn headers(pairs: &[(&HeaderName, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.append(*name, value.parse().unwrap());
    }
    headers
}

const CANARY: Mark = Mark::Test(TestRequest {
    canary: true,
    qa: false,
});
const QA: Mark = Mark::Test(TestRequest {
    canary: false,
    qa: true,
});
const QA_CANARY: Mark = Mark::Test(TestRequest {
    canary: true,
    qa: true,
});

#[rstest]
#[case::no_header(&[], Mark::Visitor)]
#[case::empty_headers(&[(&SHADOW_HEADER, ""), (&SYNTHETIC_HEADER, "")], Mark::Visitor)]
#[case::current(&[(&SHADOW_HEADER, VERIFY)], CANARY)]
#[case::previous(&[(&SHADOW_HEADER, VERIFY_OLD)], CANARY)]
#[case::empty_beside_a_token(&[(&SHADOW_HEADER, ""), (&SHADOW_HEADER, VERIFY)], CANARY)]
#[case::qa_shadow(&[(&SHADOW_HEADER, QA_SHADOW)], QA_CANARY)]
#[case::qa_synthetic(&[(&SYNTHETIC_HEADER, QA_SYNTHETIC)], QA)]
#[case::both(&[(&SHADOW_HEADER, VERIFY), (&SYNTHETIC_HEADER, QA_SYNTHETIC)], QA_CANARY)]
#[case::wrong(&[(&SHADOW_HEADER, "wrong")], Mark::Refused)]
#[case::the_digest_is_no_token(&[(&SHADOW_HEADER, "8f7a")], Mark::Refused)]
#[case::shadow_token_as_synthetic(&[(&SYNTHETIC_HEADER, QA_SHADOW)], Mark::Refused)]
#[case::synthetic_token_as_shadow(&[(&SHADOW_HEADER, QA_SYNTHETIC)], Mark::Refused)]
#[case::one_of_two_is_wrong(&[(&SHADOW_HEADER, VERIFY), (&SYNTHETIC_HEADER, "wrong")], Mark::Refused)]
#[case::the_other_is_wrong(&[(&SHADOW_HEADER, "wrong"), (&SYNTHETIC_HEADER, QA_SYNTHETIC)], Mark::Refused)]
#[case::repeated_shadow(&[(&SHADOW_HEADER, VERIFY), (&SHADOW_HEADER, VERIFY)], Mark::Refused)]
#[case::repeated_synthetic(&[(&SYNTHETIC_HEADER, QA_SYNTHETIC), (&SYNTHETIC_HEADER, "x")], Mark::Refused)]
fn a_request_is_marked_by_its_tokens(#[case] pairs: &[(&HeaderName, &str)], #[case] mark: Mark) {
    let file = written(&document());

    let traffic = TestTraffic::from_file(Some(file.path()));

    assert_eq!(traffic.mark(&headers(pairs)), mark);
}

#[test]
fn the_digest_itself_opens_nothing() {
    let file = written(&document());
    let traffic = TestTraffic::from_file(Some(file.path()));

    assert_eq!(
        traffic.mark(&headers(&[(&SHADOW_HEADER, &hex(VERIFY))])),
        Mark::Refused
    );
}

#[test]
fn without_a_file_every_token_is_refused_and_a_visitor_passes() {
    let traffic = TestTraffic::from_file(None);

    assert_eq!(
        traffic.mark(&headers(&[(&SHADOW_HEADER, VERIFY)])),
        Mark::Refused
    );
    assert_eq!(traffic.mark(&HeaderMap::new()), Mark::Visitor);
}

#[test]
fn an_account_is_synthetic_in_its_own_service_only() {
    let file = written(&document());
    let traffic = TestTraffic::from_file(Some(file.path()));
    let users = ServiceName::new("users").unwrap();
    let orders = ServiceName::new("orders").unwrap();
    let account = SubjectId::User(Uuid::parse(ACCOUNT).unwrap());
    let robot = SubjectId::Service(ServiceName::new("robot").unwrap());
    let other = SubjectId::Service(ServiceName::new("other").unwrap());

    assert!(traffic.is_synthetic(&users, &account));
    assert!(traffic.is_synthetic(&users, &robot));
    assert!(!traffic.is_synthetic(&users, &other));
    assert!(!traffic.is_synthetic(&orders, &account));
}

#[rstest]
#[case::no_json("{", "line 1 is no valid entry")]
#[case::unknown_token(r#"{"tokens":{"mine":{"current":""}}}"#, "line 1 is no valid entry")]
#[case::unknown_field(r#"{"tokens":{},"more":1}"#, "line 1 is no valid entry")]
#[case::short_digest(
    r#"{"tokens":{"verify-shadow":{"current":"ab"}}}"#,
    "a digest is not 64 lower-case hexadecimal characters"
)]
#[case::odd_digest(
    r#"{"tokens":{"qa-agents-shadow":{"current":"abc"}}}"#,
    "a digest is not 64 lower-case hexadecimal characters"
)]
#[case::upper_case_digest(
    r#"{"tokens":{"qa-agents-synthetic":{"previous":"AB"}}}"#,
    "a digest is not 64 lower-case hexadecimal characters"
)]
#[case::account_without_kind(
    r#"{"tokens":{},"syntheticAccounts":{"users":["robot"]}}"#,
    "an account is not user:<uuid> or service:<name> under the name of a service"
)]
#[case::account_with_a_wrong_id(
    r#"{"tokens":{},"syntheticAccounts":{"users":["user:1"]}}"#,
    "an account is not user:<uuid> or service:<name> under the name of a service"
)]
#[case::wrong_service(
    r#"{"tokens":{},"syntheticAccounts":{"No Name":[]}}"#,
    "an account is not user:<uuid> or service:<name> under the name of a service"
)]
fn a_file_with_a_mistake_is_named_without_its_values(#[case] text: &str, #[case] problem: &str) {
    let file = written(text);

    assert_eq!(load(file.path()).unwrap_err().to_string(), problem);
}

#[test]
fn a_file_that_breaks_or_goes_away_ends_every_token() {
    let file = written(&document());
    let traffic = TestTraffic::from_file(Some(file.path()));
    let presented = headers(&[(&SHADOW_HEADER, VERIFY)]);
    assert_eq!(traffic.mark(&presented), CANARY);

    std::fs::write(file.path(), "{").unwrap();
    traffic.reload();
    assert_eq!(traffic.mark(&presented), Mark::Refused);

    std::fs::write(file.path(), document()).unwrap();
    traffic.reload();
    assert_eq!(traffic.mark(&presented), CANARY);

    drop(file);
    traffic.reload();
    assert_eq!(traffic.mark(&presented), Mark::Refused);
}

#[test]
fn a_rotation_needs_no_restart_and_the_watcher_ends_with_the_value() {
    let file = written(r#"{"tokens":{}}"#);
    let traffic = TestTraffic::from_file(Some(file.path()));
    let watcher = traffic.watch(Duration::from_millis(5)).unwrap();
    let presented = headers(&[(&SHADOW_HEADER, VERIFY)]);
    assert_eq!(traffic.mark(&presented), Mark::Refused);

    std::fs::write(file.path(), document()).unwrap();
    let accepted = (0..2_000).any(|_try| {
        std::thread::sleep(Duration::from_millis(5));
        traffic.mark(&presented) == CANARY
    });
    assert!(accepted, "the file was not read again");

    drop(traffic);
    watcher.join().unwrap();
}

#[test]
fn without_a_file_nothing_is_watched() {
    let traffic = TestTraffic::from_file(None);

    assert!(traffic.watch(Duration::from_millis(5)).is_none());
}

#[test]
fn a_digest_is_read_byte_by_byte() {
    let text = format!("09af{}", "0".repeat(60));
    let mut expected = [0_u8; DIGEST_BYTES];
    expected[0] = 0x09;
    expected[1] = 0xaf;

    assert_eq!(digest(&text), Some(expected));
    assert_eq!(digest(&"0g".repeat(32)), None);
    assert_eq!(digest(&"g0".repeat(32)), None);
}

/// The bits that differ are gathered over all bytes: two bytes that differ in the same way must not
/// cancel each other out.
#[test]
fn a_digest_with_the_same_change_in_two_bytes_is_not_accepted() {
    let token = HeaderValue::from_static(VERIFY);
    let digest: TokenDigest = Sha256::digest(VERIFY.as_bytes()).into();
    let mut close = digest;
    close[3] ^= 0x10;
    close[20] ^= 0x10;

    assert!(accepts(&[digest], &token));
    assert!(!accepts(&[close], &token));
}
