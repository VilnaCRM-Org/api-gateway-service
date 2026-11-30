use std::error::Error as _;

use rstest::rstest;

use super::RepositoryError;
use crate::error::ReferencedByRoute;

#[rstest]
#[case(RepositoryError::AlreadyExists, "the record already exists")]
#[case(RepositoryError::NotFound, "the record was not found")]
#[case(RepositoryError::Conflict, "the record was changed concurrently")]
#[case(
    RepositoryError::Forbidden,
    "the actor lacks the administrative rights of the change"
)]
#[case(
    RepositoryError::LastAdministrator,
    "the change would leave the platform without an active global administrator"
)]
fn displays_its_errors_without_a_source(#[case] error: RepositoryError, #[case] message: &str) {
    assert_eq!(error.to_string(), message);
    assert!(error.source().is_none());
}

#[test]
fn the_refusals_under_the_lock_chain_their_cause() {
    let referenced = RepositoryError::ReferencedByRoute(ReferencedByRoute { count: 2 });

    assert_eq!(referenced.to_string(), "a route still references the entry");
    assert_eq!(
        referenced.source().unwrap().to_string(),
        "2 route(s) still reference this entry."
    );
}

#[test]
fn an_unavailable_repository_chains_its_cause() {
    let unavailable = RepositoryError::Unavailable("disk on fire".into());

    assert_eq!(unavailable.to_string(), "the repository is unavailable");
    assert_eq!(unavailable.source().unwrap().to_string(), "disk on fire");
}

#[test]
fn a_refused_repository_chains_its_cause() {
    let refused = RepositoryError::Refused("check violation".into());

    assert_eq!(refused.to_string(), "the repository refused the data");
    assert_eq!(refused.source().unwrap().to_string(), "check violation");
}

#[rstest]
#[case(RepositoryError::Conflict, true)]
#[case(RepositoryError::Unavailable("away".into()), true)]
#[case(RepositoryError::AlreadyExists, false)]
#[case(RepositoryError::NotFound, false)]
#[case(RepositoryError::Refused("out of range".into()), false)]
#[case(RepositoryError::Forbidden, false)]
fn only_a_concurrent_change_or_a_storage_failure_may_succeed_on_a_retry(
    #[case] error: RepositoryError,
    #[case] retryable: bool,
) {
    assert_eq!(error.is_retryable(), retryable);
}
