use std::time::{Duration, SystemTime};

use shared_domain::Uuid;

use super::{
    ALL_SESSIONS_REVOKED, REFRESH_TOKEN_THEFT_DETECTED, SESSION_REVOKED, USER_DELETED,
    UserEventPosition, UserEventRecord, UserRevocationEvent, UserRevocationKind,
};
use crate::value_object::session_id::SessionId;

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn position() -> UserEventPosition {
    UserEventPosition {
        topic: "user.events.v1".to_owned(),
        partition: 2,
        offset: 41,
    }
}

fn event(kind: UserRevocationKind) -> UserRevocationEvent {
    UserRevocationEvent {
        event_id: Uuid::parse("00000000-0000-7000-8000-000000000001").unwrap(),
        user: Uuid::parse("3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a").unwrap(),
        kind,
        occurred_at: at(1_700_000_000),
    }
}

#[test]
fn every_kind_names_the_event_type_of_the_user_service() {
    let session = UserRevocationKind::SessionRevoked {
        session: SessionId::new("sid-1").unwrap(),
    };

    assert_eq!(session.event_type(), SESSION_REVOKED);
    assert_eq!(
        UserRevocationKind::AllSessionsRevoked.event_type(),
        ALL_SESSIONS_REVOKED
    );
    assert_eq!(
        UserRevocationKind::RefreshTokenTheftDetected.event_type(),
        REFRESH_TOKEN_THEFT_DETECTED
    );
    assert_eq!(UserRevocationKind::UserDeleted.event_type(), USER_DELETED);
}

#[test]
fn the_cutoff_is_the_time_of_the_event_plus_the_skew() {
    let event = event(UserRevocationKind::AllSessionsRevoked);

    assert_eq!(
        event.cutoff_at(Duration::from_secs(30)),
        Some(at(1_700_000_030))
    );
    assert_eq!(event.cutoff_at(Duration::ZERO), Some(at(1_700_000_000)));
}

#[test]
fn a_cutoff_that_cannot_be_represented_is_none() {
    let mut event = event(UserRevocationKind::UserDeleted);
    event.occurred_at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::new(u64::MAX / 2, 0))
        .unwrap();

    assert_eq!(event.cutoff_at(Duration::from_secs(u64::MAX / 2)), None);
}

#[test]
fn every_record_reports_its_position() {
    let revocation = UserEventRecord::Revocation {
        event: event(UserRevocationKind::UserDeleted),
        position: position(),
    };
    let unknown = UserEventRecord::Unknown {
        event_id: Uuid::parse("00000000-0000-7000-8000-000000000002").unwrap(),
        event_type: "user.renamed".to_owned(),
        position: position(),
    };
    let undecodable = UserEventRecord::Undecodable {
        reason: "not JSON".to_owned(),
        position: position(),
    };

    for record in [revocation, unknown, undecodable] {
        assert_eq!(record.position(), &position());
    }
}
