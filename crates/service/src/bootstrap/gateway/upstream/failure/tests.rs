use rstest::rstest;

use super::*;

#[test]
fn a_refused_stream_and_a_graceful_goaway_say_the_request_never_began() {
    assert!(refused_text(
        "stream error received: refused stream before processing any application logic"
    ));
    assert!(refused_text(
        "connection error received: not a result of an error"
    ));
    assert!(refused_text(
        "connection error received: not a result of an error (b\"max_age\")"
    ));
}

#[test]
fn any_other_http2_failure_may_have_reached_the_server() {
    assert!(!refused_text(
        "stream error received: unspecific protocol error detected"
    ));
    assert!(!refused_text(
        "connection error received: unexpected internal error encountered"
    ));
    assert!(!refused_text(
        "connection error detected: not a result of an error"
    ));
    assert!(!refused_text("connection reset"));
}

#[test]
fn a_plain_error_is_not_a_cancellation() {
    let error: Box<dyn StdError + 'static> = "boom".into();

    assert!(!never_began(error.as_ref()));
}

#[rstest]
#[case(ForwardError::ConnectTimeout, "timeout")]
#[case(ForwardError::ResponseTimeout, "timeout")]
#[case(ForwardError::Overloaded, "overloaded")]
#[case(ForwardError::BodyTooLarge, "rejected")]
#[case(ForwardError::NotSent, "unavailable")]
#[case(ForwardError::NoEndpoint, "unavailable")]
#[case(ForwardError::Upstream, "unavailable")]
fn a_failure_without_a_known_cause_has_the_kind_of_its_answer(
    #[case] error: ForwardError,
    #[case] kind: &str,
) {
    assert_eq!(kind_of(error).as_str(), kind);
}
