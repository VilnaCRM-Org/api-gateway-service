use std::time::{Duration, SystemTime};

use iam_domain::{
    SessionId, UserEventPosition, UserEventRecord, UserRevocationEvent, UserRevocationKind,
};
use rstest::rstest;
use shared_domain::Uuid;
use test_support::log::LogRecorder;
use tracing::Level;

use super::{FUTURE_TOLERANCE, Undecodable, decode};

const EVENT: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";
const USER: &str = "3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a";

fn position() -> UserEventPosition {
    UserEventPosition {
        topic: "user.events.v1".to_owned(),
        partition: 3,
        offset: 99,
    }
}

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .unwrap()
}

fn decoded(payload: &str) -> UserEventRecord {
    decode(Some(payload.as_bytes()), position(), at())
}

fn neutral(event_type: &str, data: &str) -> String {
    format!(
        r#"{{"id":"{EVENT}","type":"{event_type}","occurredAt":"2023-11-14T22:13:20Z","data":{data}}}"#
    )
}

fn messenger(class: &str, body: &str) -> String {
    format!(
        r#"{{"eventClass":"{class}","eventId":"{EVENT}","occurredOn":"2023-11-14T22:13:20+00:00","body":{body}}}"#
    )
}

fn revocation(kind: UserRevocationKind) -> UserEventRecord {
    UserEventRecord::Revocation {
        event: UserRevocationEvent {
            event_id: Uuid::parse(EVENT).unwrap(),
            user: Uuid::parse(USER).unwrap(),
            kind,
            occurred_at: at(),
        },
        position: position(),
    }
}

fn undecodable(reason: Undecodable) -> UserEventRecord {
    UserEventRecord::Undecodable {
        reason: reason.reason().to_owned(),
        position: position(),
    }
}

fn session() -> UserRevocationKind {
    UserRevocationKind::SessionRevoked {
        session: SessionId::new("sid-1").unwrap(),
    }
}

#[test]
fn the_neutral_envelope_of_a_revoked_session_is_decoded() {
    let payload = neutral(
        "user.session.revoked",
        &format!(r#"{{"userId":"{USER}","sessionId":"sid-1"}}"#),
    );

    assert_eq!(decoded(&payload), revocation(session()));
}

#[rstest]
#[case("user.all_sessions_revoked", UserRevocationKind::AllSessionsRevoked)]
#[case(
    "user.refresh_token_theft_detected",
    UserRevocationKind::RefreshTokenTheftDetected
)]
#[case("user.deleted", UserRevocationKind::UserDeleted)]
fn the_neutral_envelope_of_a_user_event_is_decoded(
    #[case] event_type: &str,
    #[case] kind: UserRevocationKind,
) {
    let payload = neutral(event_type, &format!(r#"{{"userId":"{USER}"}}"#));

    assert_eq!(decoded(&payload), revocation(kind));
}

#[rstest]
#[case("App\\\\User\\\\Domain\\\\Event\\\\SessionRevokedEvent")]
#[case("SessionRevokedEvent")]
fn the_messenger_envelope_of_a_revoked_session_is_decoded_by_its_class(#[case] class: &str) {
    let payload = messenger(
        class,
        &format!(r#"{{"userId":"{USER}","sessionId":"sid-1","reason":"logout"}}"#),
    );

    assert_eq!(decoded(&payload), revocation(session()));
}

#[rstest]
#[case("AllSessionsRevokedEvent", UserRevocationKind::AllSessionsRevoked)]
#[case(
    "RefreshTokenTheftDetectedEvent",
    UserRevocationKind::RefreshTokenTheftDetected
)]
#[case("UserDeletedEvent", UserRevocationKind::UserDeleted)]
fn the_messenger_envelope_of_a_user_event_is_decoded_by_its_class(
    #[case] class: &str,
    #[case] kind: UserRevocationKind,
) {
    let payload = messenger(class, &format!(r#"{{"userId":"{USER}","email":"a@b.c"}}"#));

    assert_eq!(decoded(&payload), revocation(kind));
}

#[test]
fn a_well_formed_event_of_another_type_is_unknown() {
    let neutral = decoded(&neutral("user.renamed", "{}"));
    let messenger = decoded(&messenger("App\\\\UserSignedInEvent", "{}"));

    assert_eq!(
        neutral,
        UserEventRecord::Unknown {
            event_id: Uuid::parse(EVENT).unwrap(),
            event_type: "user.renamed".to_owned(),
            position: position(),
        }
    );
    assert_eq!(
        messenger,
        UserEventRecord::Unknown {
            event_id: Uuid::parse(EVENT).unwrap(),
            event_type: "UserSignedInEvent".to_owned(),
            position: position(),
        }
    );
}

#[test]
fn the_type_of_an_unknown_event_is_cut_to_a_bounded_length() {
    let long = "x".repeat(500);

    let UserEventRecord::Unknown { event_type, .. } = decoded(&neutral(&long, "{}")) else {
        panic!("an unknown event");
    };

    assert_eq!(event_type.chars().count(), 128);
}

#[test]
fn a_record_without_a_value_is_a_dead_letter() {
    assert_eq!(
        decode(None, position(), at()),
        undecodable(Undecodable::Empty)
    );
}

#[rstest]
#[case("not json")]
#[case("[1,2]")]
#[case("\"text\"")]
#[case("")]
fn a_value_that_is_not_a_json_object_is_a_dead_letter(#[case] payload: &str) {
    assert_eq!(decoded(payload), undecodable(Undecodable::NotAnObject));
}

#[rstest]
#[case(
    r#"{"type":"user.deleted","occurredAt":"2023-11-14T22:13:20Z","data":{}}"#,
    Undecodable::EventId
)]
#[case(r#"{"id":"nope","type":"user.deleted"}"#, Undecodable::EventId)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad"}"#,
    Undecodable::EventType
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":7}"#,
    Undecodable::EventType
)]
#[case(r#"{"eventClass":"UserDeletedEvent"}"#, Undecodable::EventId)]
#[case(
    r#"{"eventClass":3,"eventId":"0190f2a8-7b3c-7d4e-8f10-1234567890ad"}"#,
    Undecodable::EventType
)]
fn an_envelope_without_an_id_or_a_type_is_a_dead_letter(
    #[case] payload: &str,
    #[case] reason: Undecodable,
) {
    assert_eq!(decoded(payload), undecodable(reason));
}

#[rstest]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.deleted","data":{"userId":"3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a"}}"#,
    Undecodable::OccurredAt
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.deleted","occurredAt":"soon","data":{"userId":"3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a"}}"#,
    Undecodable::OccurredAt
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.deleted","occurredAt":"2023-11-14T22:13:20Z"}"#,
    Undecodable::Data
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.deleted","occurredAt":"2023-11-14T22:13:20Z","data":[]}"#,
    Undecodable::Data
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.deleted","occurredAt":"2023-11-14T22:13:20Z","data":{"userId":"nobody"}}"#,
    Undecodable::UserId
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.session.revoked","occurredAt":"2023-11-14T22:13:20Z","data":{"userId":"3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a"}}"#,
    Undecodable::SessionId
)]
#[case(
    r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.session.revoked","occurredAt":"2023-11-14T22:13:20Z","data":{"userId":"3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a","sessionId":""}}"#,
    Undecodable::SessionId
)]
fn a_known_event_that_lacks_a_field_is_a_dead_letter(
    #[case] payload: &str,
    #[case] reason: Undecodable,
) {
    assert_eq!(decoded(payload), undecodable(reason));
}

#[test]
fn the_reason_of_a_dead_letter_never_holds_a_part_of_the_payload() {
    let secret = "super-secret-token";
    let payload = format!(r#"{{"id":"{secret}","type":"user.deleted"}}"#);

    let UserEventRecord::Undecodable { reason, .. } = decoded(&payload) else {
        panic!("a dead letter");
    };

    assert!(!reason.contains(secret));
}

#[test]
fn every_reason_has_its_own_text() {
    let reasons = [
        Undecodable::Empty,
        Undecodable::NotAnObject,
        Undecodable::EventId,
        Undecodable::EventType,
        Undecodable::OccurredAt,
        Undecodable::Data,
        Undecodable::UserId,
        Undecodable::SessionId,
    ];

    let mut texts: Vec<&str> = reasons.iter().map(|reason| reason.reason()).collect();
    texts.sort_unstable();
    texts.dedup();

    assert_eq!(texts.len(), reasons.len());
}

#[rstest]
#[case::session("user.session.revoked", format!(r#"{{"userId":"{USER}","sessionId":"abc"}}"#))]
#[case::all_sessions("user.all_sessions_revoked", format!(r#"{{"userId":"{USER}"}}"#))]
#[case::theft("user.refresh_token_theft_detected", format!(r#"{{"userId":"{USER}"}}"#))]
#[case::deleted("user.deleted", format!(r#"{{"userId":"{USER}"}}"#))]
fn a_revocation_beyond_the_future_tolerance_is_clamped_and_applied(
    #[case] event_type: &str,
    #[case] data: String,
) {
    let payload = neutral(event_type, &data);
    let now = at()
        .checked_sub(FUTURE_TOLERANCE)
        .and_then(|time| time.checked_sub(Duration::from_secs(1)))
        .unwrap();

    let record = decode(Some(payload.as_bytes()), position(), now);

    let UserEventRecord::Revocation { event, .. } = record else {
        panic!("the revocation must be applied, not dropped");
    };
    assert_eq!(
        event.occurred_at,
        now.checked_add(FUTURE_TOLERANCE).unwrap()
    );
}

#[test]
fn a_time_that_cannot_be_parsed_is_still_undecodable() {
    let payload = format!(
        r#"{{"id":"{EVENT}","type":"user.deleted","occurredAt":"tomorrow","data":{{"userId":"{USER}"}}}}"#
    );

    assert_eq!(decoded(&payload), undecodable(Undecodable::OccurredAt));
}

#[test]
fn an_event_within_the_future_tolerance_is_decoded() {
    let payload = neutral("user.deleted", &format!(r#"{{"userId":"{USER}"}}"#));
    let now = at().checked_sub(FUTURE_TOLERANCE).unwrap();

    let record = decode(Some(payload.as_bytes()), position(), now);

    assert!(matches!(record, UserEventRecord::Revocation { .. }));
}

#[test]
fn a_clamped_time_is_warned_about_with_the_id_of_its_event() {
    let data = format!(r#"{{"userId":"{USER}"}}"#);
    let payload = neutral("user.deleted", &data);
    let long_before = at()
        .checked_sub(FUTURE_TOLERANCE)
        .and_then(|time| time.checked_sub(Duration::from_secs(1)))
        .unwrap();
    let (recorder, _guard) = LogRecorder::install();

    let record = decode(Some(payload.as_bytes()), position(), long_before);

    let UserEventRecord::Revocation { event, .. } = record else {
        panic!("the revocation must be applied, not dropped");
    };
    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::WARN);
    assert_eq!(
        lines[0].message,
        "a user event claims a time beyond the tolerance; it is applied at the limit"
    );
    assert_eq!(
        lines[0].field("metric"),
        Some("user_events_future_clamped_total")
    );
    assert_eq!(
        lines[0].field("event_id"),
        Some(event.event_id.to_string().as_str())
    );
}
