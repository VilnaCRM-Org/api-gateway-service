use std::time::{Duration, SystemTime};

use iam_domain::{RepositoryError, ServiceName};
use sqlx::types::time::OffsetDateTime;

use super::{RegistrationRow, restore};

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn row() -> RegistrationRow {
    RegistrationRow {
        service: "stub".to_owned(),
        routing_url: "http://federation-stub:4001/graphql".to_owned(),
        created_at: OffsetDateTime::from(at(10)),
        updated_at: OffsetDateTime::from(at(20)),
    }
}

#[test]
fn a_stored_row_is_rebuilt_into_its_registration() {
    let registration = restore(&row()).unwrap();

    let parts = registration.parts();
    assert_eq!(parts.service, ServiceName::new("stub").unwrap());
    assert_eq!(
        parts.routing_url.as_str(),
        "http://federation-stub:4001/graphql"
    );
    assert_eq!((parts.created_at, parts.updated_at), (at(10), at(20)));
}

#[test]
fn a_stored_service_that_breaks_its_invariant_is_unusable_data() {
    let stored = RegistrationRow {
        service: "Stub".to_owned(),
        ..row()
    };

    let error = restore(&stored).unwrap_err();

    assert!(matches!(&error, RepositoryError::Unavailable(source)
        if source.to_string() == "a stored subgraph service is invalid"));
}

#[test]
fn a_stored_routing_url_that_breaks_its_invariant_is_unusable_data() {
    let stored = RegistrationRow {
        routing_url: "ftp://stub".to_owned(),
        ..row()
    };

    let error = restore(&stored).unwrap_err();

    assert!(matches!(&error, RepositoryError::Unavailable(source)
        if source.to_string() == "a stored routing URL is invalid"));
}
