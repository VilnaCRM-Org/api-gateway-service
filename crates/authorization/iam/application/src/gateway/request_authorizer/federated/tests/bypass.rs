//! The bypass target that the authorization of a federated request hands the pipeline (Story 8.6
//! of issue #27): read from the plan the request was decided with, for a single operation only.

use std::sync::Arc;

use iam_domain::{
    EnforcementMode, HttpMethod, NormalizedPath, PathNormalizer, PolicySnapshot, ServiceName,
    SubgraphBinding, SubgraphPath, UpstreamId,
};

use super::{STUB_AND_IAM, allowed, bare, denied, federated, named, published, traced};
use crate::fixtures::principal;
use crate::gateway::graphql_request::GraphQlOperation;
use crate::gateway::request_authorizer::federated::{BypassTarget, FederatedAuthorization};
use crate::gateway::request_authorizer::{BypassVariables, GraphQlAuthorization, RouteRequest};

/// The upstream the stub subgraph is bound to.
const STUB_UPSTREAM: &str = "00000000-0000-0000-0000-0000000000a6";

/// A query that the stub subgraph answers alone.
const STUB_ONLY: &str = "{ projects { id name } }";

fn binding() -> SubgraphBinding {
    SubgraphBinding {
        upstream_id: UpstreamId::parse(STUB_UPSTREAM).unwrap(),
        path: SubgraphPath::new("/subgraph/graphql").unwrap(),
    }
}

/// The golden supergraph with `grants`, and the stub subgraph bound when `bound` says so.
fn snapshot(grants: &[&str], bound: bool) -> Arc<dyn PolicySnapshot> {
    let published = published(bare(grants), "a6", STUB_AND_IAM, |_stub| ());
    if bound {
        Arc::new(published.with_subgraph_binding("STUB", binding()))
    } else {
        Arc::new(published)
    }
}

async fn routed(
    snapshot: &Arc<dyn PolicySnapshot>,
    operations: &[GraphQlOperation],
) -> FederatedAuthorization {
    let service = ServiceName::new("federation").unwrap();
    let path: NormalizedPath = PathNormalizer::normalize("/graphql").unwrap();
    let request = RouteRequest {
        snapshot,
        service: &service,
        enforcement: EnforcementMode::Enforce,
        method: HttpMethod::Post,
        path: &path,
        request_id: None,
    };
    federated()
        .authorize_routed(&request, &principal(), operations)
        .await
}

#[tokio::test]
async fn an_allowed_single_operation_of_a_bound_subgraph_carries_its_bypass_target() {
    let snapshot = snapshot(&["gql:stub:*"], true);

    let routed = routed(&snapshot, &[named(STUB_ONLY, None)]).await;

    assert_eq!(
        routed.bypass,
        Some(BypassTarget {
            owner: ServiceName::new("stub").unwrap(),
            binding: binding(),
            variables: BypassVariables::default(),
        })
    );
    assert_eq!(traced(routed.authorization).authorization, allowed());
}

#[tokio::test]
async fn a_batch_goes_to_the_router_even_when_every_operation_could_bypass_it() {
    let snapshot = snapshot(&["gql:stub:*"], true);
    let operations = [named(STUB_ONLY, None), named("{ projects { id } }", None)];

    let routed = routed(&snapshot, &operations).await;

    assert_eq!(routed.bypass, None);
    assert_eq!(traced(routed.authorization).authorization, allowed());
}

#[tokio::test]
async fn an_unbound_subgraph_or_a_query_that_needs_the_router_has_no_bypass_target() {
    let unbound = snapshot(&["gql:stub:*"], false);
    let bound = snapshot(&["gql:stub:*", "gql:iam:*"], true);
    let joined = named("{ projects { name ownerRole { name } } }", None);

    assert_eq!(
        routed(&unbound, &[named(STUB_ONLY, None)]).await.bypass,
        None
    );
    assert_eq!(routed(&bound, &[joined]).await.bypass, None);
}

#[tokio::test]
async fn a_denied_operation_carries_no_bypass_target() {
    let snapshot = snapshot(&["gql:other:*"], true);

    let routed = routed(&snapshot, &[named(STUB_ONLY, None)]).await;

    assert_eq!(routed.bypass, None);
    assert!(matches!(
        routed.authorization,
        GraphQlAuthorization::Decided(ref traced)
            if traced.authorization == denied(iam_domain::DecisionReason::PermissionMissing)
    ));
}
