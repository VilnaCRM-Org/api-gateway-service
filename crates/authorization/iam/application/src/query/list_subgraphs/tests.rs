use std::sync::Arc;

use iam_domain::{ServiceName, SubgraphRegistrationRepository};
use rstest::rstest;
use shared_domain::{Query as _, QueryHandler as _};
use test_support::federation::FakeSubgraphRegistrationRepository;

use super::{ListSubgraphsQuery, ListSubgraphsQueryHandler, MAX_PAGE_SIZE, SubgraphPage};
use crate::error::IamError;
use crate::supergraph_fixtures::registrations;

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn handler(repository: Arc<FakeSubgraphRegistrationRepository>) -> ListSubgraphsQueryHandler {
    let registrations: Arc<dyn SubgraphRegistrationRepository> = repository;
    ListSubgraphsQueryHandler::new(registrations)
}

fn services(page: &SubgraphPage) -> Vec<String> {
    page.registrations
        .iter()
        .map(|registration| registration.service.to_string())
        .collect()
}

async fn page(limit: u32, after: Option<&str>) -> SubgraphPage {
    handler(registrations(&["stub", "billing", "iam"]))
        .handle(ListSubgraphsQuery {
            limit,
            after: after.map(service),
        })
        .await
        .unwrap()
}

#[test]
fn the_query_is_named_after_its_type() {
    assert_eq!(ListSubgraphsQuery::NAME, "ListSubgraphsQuery");
}

#[tokio::test]
async fn a_page_holds_the_first_services_and_the_cursor_of_the_next_page() {
    let first = page(2, None).await;

    assert_eq!(services(&first), ["billing", "iam"]);
    assert_eq!(first.next_after, Some(service("iam")));
}

#[tokio::test]
async fn the_next_page_starts_after_the_cursor_and_the_last_page_has_no_cursor() {
    let last = page(2, Some("iam")).await;

    assert_eq!(services(&last), ["stub"]);
    assert_eq!(last.next_after, None);
}

#[tokio::test]
async fn a_page_that_holds_every_remaining_registration_has_no_cursor() {
    let whole = page(3, None).await;

    assert_eq!(services(&whole), ["billing", "iam", "stub"]);
    assert_eq!(whole.next_after, None);
}

#[rstest]
#[case(0, 1)]
#[case(MAX_PAGE_SIZE + 1, 3)]
#[tokio::test]
async fn a_limit_outside_the_range_is_brought_into_it(#[case] limit: u32, #[case] size: usize) {
    assert_eq!(page(limit, None).await.registrations.len(), size);
}

#[tokio::test]
async fn a_failing_repository_is_a_storage_failure() {
    let error = handler(Arc::new(FakeSubgraphRegistrationRepository::failing()))
        .handle(ListSubgraphsQuery {
            limit: 10,
            after: None,
        })
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)), "{error:?}");
}
