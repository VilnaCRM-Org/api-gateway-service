use std::sync::Arc;

use iam_domain::{ServiceName, SubgraphRegistrationRepository};
use shared_domain::{Query as _, QueryHandler as _};
use test_support::federation::FakeSubgraphRegistrationRepository;

use super::{GetSubgraphQuery, GetSubgraphQueryHandler};
use crate::error::IamError;
use crate::supergraph_fixtures::{registration, registrations};

fn handler(repository: Arc<FakeSubgraphRegistrationRepository>) -> GetSubgraphQueryHandler {
    let registrations: Arc<dyn SubgraphRegistrationRepository> = repository;
    GetSubgraphQueryHandler::new(registrations)
}

fn query(name: &str) -> GetSubgraphQuery {
    GetSubgraphQuery {
        service: ServiceName::new(name).unwrap(),
    }
}

#[test]
fn the_query_is_named_after_its_type() {
    assert_eq!(GetSubgraphQuery::NAME, "GetSubgraphQuery");
}

#[tokio::test]
async fn a_registered_service_answers_its_registration_and_another_answers_none() {
    let handler = handler(registrations(&["stub"]));

    let found = handler.handle(query("stub")).await.unwrap();
    let missing = handler.handle(query("billing")).await.unwrap();

    assert_eq!(found, Some(registration("stub").parts().clone()));
    assert_eq!(missing, None);
}

#[tokio::test]
async fn a_failing_repository_is_a_storage_failure() {
    let error = handler(Arc::new(FakeSubgraphRegistrationRepository::failing()))
        .handle(query("stub"))
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)), "{error:?}");
}
