use std::time::{Duration, SystemTime};

use iam_domain::{ContentHash, PolicyVersion, RepositoryError};
use sqlx::types::time::OffsetDateTime;

use super::{SupergraphRow, restore};

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn row() -> SupergraphRow {
    SupergraphRow {
        content_hash: vec![0x33; 32],
        sdl: "schema { query: Query }".to_owned(),
        policy_version: 4,
        created_at: OffsetDateTime::from(at(10)),
    }
}

#[test]
fn a_stored_row_is_rebuilt_into_the_active_supergraph() {
    let supergraph = restore(&row()).unwrap();

    assert_eq!(
        supergraph.content_hash,
        ContentHash::new(&[0x33; 32]).unwrap()
    );
    assert_eq!(supergraph.sdl, "schema { query: Query }");
    assert_eq!(supergraph.policy_version, PolicyVersion::new(4).unwrap());
    assert_eq!(supergraph.created_at, at(10));
}

#[test]
fn a_stored_hash_that_is_not_32_bytes_long_is_unusable_data() {
    let stored = SupergraphRow {
        content_hash: vec![0x33; 31],
        ..row()
    };

    let error = restore(&stored).unwrap_err();

    assert!(matches!(&error, RepositoryError::Unavailable(source)
        if source.to_string() == "a stored supergraph hash is invalid"));
}

#[test]
fn a_stored_negative_policy_version_is_unusable_data() {
    let stored = SupergraphRow {
        policy_version: -1,
        ..row()
    };

    let error = restore(&stored).unwrap_err();

    assert!(matches!(&error, RepositoryError::Unavailable(source)
        if source.to_string() == "a stored supergraph policy version is invalid"));
}
