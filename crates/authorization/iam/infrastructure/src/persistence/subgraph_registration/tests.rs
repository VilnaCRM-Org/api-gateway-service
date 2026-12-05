use std::time::{Duration, SystemTime};

use iam_domain::{RepositoryError, ServiceName, SubgraphPath, UpstreamId};
use sqlx::types::Uuid as SqlUuid;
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
        upstream_id: None,
        path: None,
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
    assert_eq!(parts.binding, None);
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

const UPSTREAM: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

fn upstream() -> SqlUuid {
    SqlUuid::parse_str(UPSTREAM).unwrap()
}

#[test]
fn a_stored_binding_is_rebuilt_into_the_upstream_and_the_path() {
    let stored = RegistrationRow {
        upstream_id: Some(upstream()),
        path: Some("/api/graphql".to_owned()),
        ..row()
    };

    let registration = restore(&stored).unwrap();

    let binding = registration.parts().binding.clone().unwrap();
    assert_eq!(binding.upstream_id, UpstreamId::parse(UPSTREAM).unwrap());
    assert_eq!(binding.path, SubgraphPath::new("/api/graphql").unwrap());
}

#[test]
fn a_stored_path_that_breaks_its_invariant_is_unusable_data() {
    let stored = RegistrationRow {
        upstream_id: Some(upstream()),
        path: Some("graphql".to_owned()),
        ..row()
    };

    let error = restore(&stored).unwrap_err();

    assert!(matches!(&error, RepositoryError::Unavailable(source)
        if source.to_string() == "a stored subgraph path is invalid"));
}

#[test]
fn a_stored_binding_with_only_one_half_is_unusable_data() {
    let halves = [
        RegistrationRow {
            upstream_id: Some(upstream()),
            ..row()
        },
        RegistrationRow {
            path: Some("/graphql".to_owned()),
            ..row()
        },
    ];

    for stored in halves {
        let error = restore(&stored).unwrap_err();

        assert!(matches!(&error, RepositoryError::Unavailable(source)
            if source.to_string() == "a stored subgraph binding is incomplete"));
    }
}
