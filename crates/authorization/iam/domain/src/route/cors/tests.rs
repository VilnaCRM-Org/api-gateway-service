use rstest::rstest;

use super::{CorsDraft, CorsPolicy};
use crate::error::InvalidRoute;
use crate::value_object::http_method::HttpMethod;

fn draft() -> CorsDraft {
    CorsDraft {
        origins: vec!["https://app.example.com".to_owned()],
        methods: vec![HttpMethod::Get, HttpMethod::Post],
        headers: vec!["Content-Type".to_owned(), "X-Request-Id".to_owned()],
        allow_credentials: true,
        max_age_seconds: 86_400,
    }
}

#[test]
fn a_valid_draft_is_kept() {
    let policy = CorsPolicy::new(draft()).unwrap();

    assert_eq!(policy.origins(), ["https://app.example.com"]);
    assert_eq!(policy.methods(), [HttpMethod::Get, HttpMethod::Post]);
    assert_eq!(policy.headers(), ["Content-Type", "X-Request-Id"]);
    assert!(policy.allow_credentials());
    assert_eq!(policy.max_age_seconds(), 86_400);
}

#[rstest]
#[case::no_origin(vec![], InvalidRoute::CorsOriginRequired)]
#[case::wildcard(vec!["*".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::no_scheme(vec!["app.example.com".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::path(vec!["https://app.example.com/x".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::empty_authority(vec!["https://".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::plain_http(vec!["http://insecure.test".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::one_plain_http_among_https(
    vec!["https://app.example.com".to_owned(), "http://app.example.com".to_owned()],
    InvalidRoute::CorsOriginFormat
)]
#[case::upper_case_scheme(vec!["HTTPS://app.example.com".to_owned()], InvalidRoute::CorsOriginFormat)]
fn invalid_origins_are_refused(#[case] origins: Vec<String>, #[case] expected: InvalidRoute) {
    let violations = CorsPolicy::new(CorsDraft { origins, ..draft() }).unwrap_err();

    assert_eq!(violations, vec![expected]);
}

#[test]
fn an_invalid_header_is_refused() {
    let violations = CorsPolicy::new(CorsDraft {
        headers: vec!["Bad Header".to_owned()],
        ..draft()
    })
    .unwrap_err();

    assert_eq!(violations, vec![InvalidRoute::CorsHeaderFormat]);
}

#[rstest]
#[case(-1)]
#[case(86_401)]
#[case(4_294_967_297)]
fn a_max_age_outside_one_day_is_refused(#[case] seconds: i64) {
    let violations = CorsPolicy::new(CorsDraft {
        max_age_seconds: seconds,
        ..draft()
    })
    .unwrap_err();

    assert_eq!(violations, vec![InvalidRoute::CorsMaxAgeRange]);
}

#[test]
fn every_violation_is_reported() {
    let violations = CorsPolicy::new(CorsDraft {
        origins: Vec::new(),
        headers: vec![String::new()],
        max_age_seconds: -1,
        ..draft()
    })
    .unwrap_err();

    assert_eq!(
        violations,
        vec![
            InvalidRoute::CorsOriginRequired,
            InvalidRoute::CorsHeaderFormat,
            InvalidRoute::CorsMaxAgeRange,
        ]
    );
}

#[test]
fn several_exact_https_origins_with_ports_and_ipv6_are_kept() {
    let origins = vec![
        "https://app.example.com".to_owned(),
        "https://localhost:8443".to_owned(),
        "https://[::1]:8443".to_owned(),
    ];

    let policy = CorsPolicy::new(CorsDraft {
        origins: origins.clone(),
        ..draft()
    })
    .unwrap();

    assert_eq!(policy.origins(), origins.as_slice());
}

#[test]
fn a_zero_max_age_is_allowed() {
    let policy = CorsPolicy::new(CorsDraft {
        max_age_seconds: 0,
        ..draft()
    })
    .unwrap();

    assert_eq!(policy.max_age_seconds(), 0);
}

#[rstest]
#[case::plain_http(vec!["http://insecure.test".to_owned()])]
#[case::plain_http_with_port(vec!["http://localhost:3000".to_owned()])]
#[case::http_among_https(vec![
    "https://app.example.com".to_owned(),
    "http://app.example.com".to_owned(),
])]
#[case::https(vec!["https://app.example.com".to_owned()])]
fn a_restored_policy_keeps_the_exact_http_origins_written_before_https_was_required(
    #[case] origins: Vec<String>,
) {
    let policy = CorsPolicy::restored(CorsDraft {
        origins: origins.clone(),
        ..draft()
    })
    .unwrap();

    assert_eq!(policy.origins(), origins.as_slice());
    assert_eq!(policy.max_age_seconds(), 86_400);
}

#[rstest]
#[case::no_origin(vec![], InvalidRoute::CorsOriginRequired)]
#[case::wildcard(vec!["*".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::http_wildcard(vec!["http://*".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::no_scheme(vec!["app.example.com".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::http_path(vec!["http://app.example.com/x".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::http_space(vec!["http://app example.com".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::empty_http_authority(vec!["http://".to_owned()], InvalidRoute::CorsOriginFormat)]
#[case::other_scheme(vec!["ftp://app.example.com".to_owned()], InvalidRoute::CorsOriginFormat)]
fn a_restored_policy_still_refuses_an_origin_that_was_never_exact(
    #[case] origins: Vec<String>,
    #[case] expected: InvalidRoute,
) {
    let violations = CorsPolicy::restored(CorsDraft { origins, ..draft() }).unwrap_err();

    assert_eq!(violations, vec![expected]);
}

#[test]
fn a_restored_policy_keeps_the_header_and_max_age_rules() {
    let violations = CorsPolicy::restored(CorsDraft {
        origins: vec!["http://legacy.test".to_owned()],
        headers: vec!["bad header".to_owned()],
        max_age_seconds: 86_401,
        ..draft()
    })
    .unwrap_err();

    assert_eq!(
        violations,
        vec![
            InvalidRoute::CorsHeaderFormat,
            InvalidRoute::CorsMaxAgeRange
        ]
    );
}

fn legacy() -> CorsPolicy {
    CorsPolicy::restored(CorsDraft {
        origins: vec!["http://legacy.test".to_owned()],
        ..draft()
    })
    .unwrap()
}

#[test]
fn a_revised_policy_equal_to_the_stored_one_keeps_its_http_origin() {
    let kept = legacy();

    let policy = CorsPolicy::revised(
        CorsDraft {
            origins: vec!["http://legacy.test".to_owned()],
            ..draft()
        },
        Some(&kept),
    )
    .unwrap();

    assert_eq!(policy, kept);
}

#[rstest]
#[case::other_http_origin(vec!["http://other.test".to_owned()])]
#[case::http_origin_added(vec![
    "http://legacy.test".to_owned(),
    "http://other.test".to_owned(),
])]
fn a_revised_policy_with_a_new_http_origin_is_refused(#[case] origins: Vec<String>) {
    let violations =
        CorsPolicy::revised(CorsDraft { origins, ..draft() }, Some(&legacy())).unwrap_err();

    assert_eq!(violations, vec![InvalidRoute::CorsOriginFormat]);
}

#[test]
fn a_revised_policy_that_changes_another_member_needs_https() {
    let violations = CorsPolicy::revised(
        CorsDraft {
            origins: vec!["http://legacy.test".to_owned()],
            max_age_seconds: 60,
            ..draft()
        },
        Some(&legacy()),
    )
    .unwrap_err();

    assert_eq!(violations, vec![InvalidRoute::CorsOriginFormat]);
}

#[test]
fn a_revised_policy_without_a_stored_one_needs_https() {
    let violations = CorsPolicy::revised(
        CorsDraft {
            origins: vec!["http://legacy.test".to_owned()],
            ..draft()
        },
        None,
    )
    .unwrap_err();

    assert_eq!(violations, vec![InvalidRoute::CorsOriginFormat]);
}

#[test]
fn a_revised_policy_with_https_origins_is_the_new_one() {
    let policy = CorsPolicy::revised(draft(), Some(&legacy())).unwrap();

    assert_eq!(policy, CorsPolicy::new(draft()).unwrap());
}
