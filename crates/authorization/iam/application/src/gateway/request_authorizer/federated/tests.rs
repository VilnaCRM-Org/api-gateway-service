use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    AssignmentScope, AssignmentState, CatalogueEntryState, ChunkId, CompiledRoleSet,
    DecisionReason, EnforcementMode, GrantStatus, HttpMethod, NormalizedPath, PathNormalizer,
    PermissionGrant, PolicySnapshot, PolicyVersion, PublishedSupergraph, RoleId, ServiceName,
    SubjectRef,
};
use shared_domain::Uuid;
use test_support::bus::FakeCommandBus;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::id::SequenceUuidGenerator;
use test_support::token::FakeTokenRepository;

use super::FederatedRequestAuthorizer;
use crate::access_log::AuditGate;
use crate::document_cache_fixtures::MapDocumentCache;
use crate::fixtures::{ROLE, USER, principal};
use crate::gateway::graphql_request::{
    BLOCKING_THRESHOLD_BYTES, GraphQlOperation, GraphQlRequestAnalyzer, ParseBudgetSettings,
    ParseObserver, ParseSite,
};
use crate::gateway::request_authorizer::{
    Authorization, GraphQlAuthorization, RequestAuthorizer, RouteRequest, TracedAuthorization,
};
use crate::gateway::snapshot_reads::{FederatedTypeGraph, FederatedTypeGraphCache};

mod bypass;
mod plan_cache;
mod plan_weight;
mod precompute;

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../../../../domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

/// A supergraph of two services that share the entity `Project` and the interface `Node`, with a
/// union, a mutation and a type that no subgraph owns.
const SHARED: &str = r#"schema
  @link(url: "https://specs.apollo.dev/link/v1.0")
  @link(url: "https://specs.apollo.dev/join/v0.3", for: EXECUTION)
{
  query: Query
  mutation: Mutation
}

directive @join__field(graph: join__Graph, requires: join__FieldSet, provides: join__FieldSet, type: String, external: Boolean, override: String, usedOverridden: Boolean) repeatable on FIELD_DEFINITION | INPUT_FIELD_DEFINITION

directive @join__graph(name: String!, url: String!) on ENUM_VALUE

directive @join__implements(graph: join__Graph!, interface: String!) repeatable on OBJECT | INTERFACE

directive @join__type(graph: join__Graph!, key: join__FieldSet, extension: Boolean! = false, resolvable: Boolean! = true, isInterfaceObject: Boolean! = false) repeatable on OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT | SCALAR

directive @join__unionMember(graph: join__Graph!, member: String!) repeatable on UNION

directive @link(url: String, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA

scalar join__FieldSet

enum join__Graph {
  BILLING @join__graph(name: "billing", url: "http://billing:8080/graphql")
  STUB @join__graph(name: "stub", url: "http://federation-stub:8080/graphql")
}

scalar link__Import

enum link__Purpose {
  SECURITY
  EXECUTION
}

type Mutation @join__type(graph: BILLING) {
  pay(id: ID!): Boolean @join__field(graph: BILLING)
}

interface Node @join__type(graph: BILLING) @join__type(graph: STUB) {
  id: ID!
  secret: String
}

type Orphan {
  name: String
}

union Owner @join__type(graph: BILLING) @join__unionMember(graph: BILLING, member: "Team") @join__unionMember(graph: BILLING, member: "User") = Team | User

type Project implements Node @join__type(graph: BILLING, key: "id") @join__type(graph: STUB, key: "id") @join__implements(graph: BILLING, interface: "Node") @join__implements(graph: STUB, interface: "Node") {
  budget: Int @join__field(graph: BILLING)
  id: ID!
  name: String! @join__field(graph: STUB)
  secret: String @join__field(graph: STUB)
}

type Query @join__type(graph: BILLING) @join__type(graph: STUB) {
  node(id: ID!): Node @join__field(graph: STUB)
  orphan: Orphan @join__field(graph: STUB)
  owner: Owner @join__field(graph: BILLING)
  projects: [Project!]! @join__field(graph: STUB)
}

type Team @join__type(graph: BILLING) {
  name: String!
}

type User @join__type(graph: BILLING) {
  name: String!
}
"#;

/// The operation of the acceptance criteria: a stub root field, a stub entity field and an IAM
/// entity reached through it.
const PROJECTS: &str = "{ projects { name ownerRole { id name } } }";

/// Every stub key of [`PROJECTS`] but `Project.name`.
const WITHOUT_PROJECT_NAME: [&str; 3] = [
    "gql:stub:Query.projects",
    "gql:stub:Project.ownerRole",
    "gql:stub:Role.id",
];

const INTROSPECTION: &str = "{ __schema { queryType { name } } }";

fn version() -> PolicyVersion {
    PolicyVersion::new(9).unwrap()
}

/// The catalogue of `iam` that the guard reads its root field keys from.
fn iam_catalogue() -> Vec<CatalogueEntryState> {
    vec![CatalogueEntryState {
        key: "gql:iam:Query.roles".to_owned(),
        sensitive: false,
        audit_always: false,
        return_type: Some("Role".to_owned()),
        possible_types: Vec::new(),
    }]
}

/// The bare snapshot: the user holds one role with `grants`, and `iam` has its catalogue.
fn bare(grants: &[&str]) -> GatewaySnapshot {
    let role = RoleId::parse(ROLE).unwrap();
    let set = CompiledRoleSet::compile(
        grants
            .iter()
            .map(|raw| (PermissionGrant::parse(raw).unwrap(), GrantStatus::Active)),
    );
    GatewaySnapshot::at(version())
        .with_assignments(
            SubjectRef::user(Uuid::parse(USER).unwrap()),
            vec![AssignmentState {
                role,
                scope: AssignmentScope::Global,
                expires_at_micros: None,
            }],
        )
        .with_role_set(role, set)
        .with_catalogue(ServiceName::new("iam").unwrap(), iam_catalogue())
}

/// The unmarked catalogue entry of `key`, without type information.
fn unmarked(key: String) -> CatalogueEntryState {
    CatalogueEntryState::untyped(key, [false, false])
}

/// `snapshot` with the supergraph `text` and, for every subgraph but `iam`, a catalogue of one
/// unmarked entry per field it owns; `edit` then changes the catalogue of the stub service.
fn published(
    snapshot: GatewaySnapshot,
    hash: &str,
    text: &str,
    edit: impl FnOnce(&mut Vec<CatalogueEntryState>),
) -> GatewaySnapshot {
    published_with(snapshot, hash, text, |catalogues| {
        edit(catalogue_of(catalogues, "stub"));
    })
}

/// The catalogues of the subgraph services, by service.
type Catalogues = BTreeMap<ServiceName, Vec<CatalogueEntryState>>;

/// The catalogue of `service` in `catalogues`, created empty when it has none.
fn catalogue_of<'a>(
    catalogues: &'a mut Catalogues,
    service: &str,
) -> &'a mut Vec<CatalogueEntryState> {
    catalogues
        .entry(ServiceName::new(service).unwrap())
        .or_default()
}

/// [`published`] with `edit` applied to the catalogues of every service: a catalogue of `iam` that
/// `edit` adds replaces the one of `snapshot`, and a service that `edit` removes has none.
fn published_with(
    snapshot: GatewaySnapshot,
    hash: &str,
    text: &str,
    edit: impl FnOnce(&mut Catalogues),
) -> GatewaySnapshot {
    let mut catalogues = Catalogues::new();
    if let Ok(graph) = FederatedTypeGraph::parse(ChunkId::new(hash).unwrap(), text) {
        for (coordinate, _field) in graph.types().fields() {
            for owner in graph.field(coordinate).unwrap().owners() {
                let key = coordinate.permission_key(owner).to_string();
                catalogues
                    .entry(owner.clone())
                    .or_default()
                    .push(unmarked(key));
            }
        }
    }
    catalogues.remove(&ServiceName::new("iam").unwrap());
    edit(&mut catalogues);
    let snapshot = catalogues
        .into_iter()
        .fold(snapshot, |snapshot, (service, entries)| {
            snapshot.with_catalogue(service, entries)
        });
    snapshot.with_supergraph(PublishedSupergraph {
        hash: ChunkId::new(hash).unwrap(),
        text: Arc::from(text),
    })
}

/// The snapshot with `grants` and the supergraph `text`.
fn snapshot_over(text: &str, grants: &[&str]) -> Arc<dyn PolicySnapshot> {
    let hash = if text == SHARED { "b2" } else { "a1" };
    Arc::new(published(bare(grants), hash, text, |_stub| ()))
}

/// The typed entries of the stub service: `Project.name` is sensitive and `Query.projects` is
/// always audited.
fn stub_catalogue() -> Vec<CatalogueEntryState> {
    let field = |key: &str, return_type: &str, sensitive: bool| CatalogueEntryState {
        key: key.to_owned(),
        sensitive,
        audit_always: !sensitive,
        return_type: Some(return_type.to_owned()),
        possible_types: Vec::new(),
    };
    vec![
        field("gql:stub:Query.projects", "Project", false),
        field("gql:stub:Project.name", "String", true),
    ]
}

/// The snapshot with `grants`, the golden supergraph and the catalogue of the stub service with
/// `entries` added to its unmarked entries.
fn snapshot_marking(grants: &[&str], entries: Vec<CatalogueEntryState>) -> Arc<dyn PolicySnapshot> {
    Arc::new(published(bare(grants), "c3", STUB_AND_IAM, |stub| {
        stub.extend(entries);
    }))
}

/// The snapshot with `grants`, the golden supergraph and the marked catalogue of the stub service.
fn marked_snapshot(grants: &[&str]) -> Arc<dyn PolicySnapshot> {
    snapshot_marking(grants, stub_catalogue())
}

/// The snapshot with `grants` and the golden supergraph.
fn snapshot(grants: &[&str]) -> Arc<dyn PolicySnapshot> {
    snapshot_over(STUB_AND_IAM, grants)
}

fn analyzer(budget: ParseBudgetSettings) -> GraphQlRequestAnalyzer {
    GraphQlRequestAnalyzer::new(Arc::new(MapDocumentCache::default()), budget)
}

fn bare_authorizer() -> RequestAuthorizer {
    RequestAuthorizer::new(
        Arc::new(FakeTokenRepository::new()),
        Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        Arc::new(FakeCommandBus::unregistered()),
    )
}

fn federated_over(analyzer: GraphQlRequestAnalyzer) -> FederatedRequestAuthorizer {
    FederatedRequestAuthorizer::new(
        Arc::new(bare_authorizer().with_graphql(Arc::new(analyzer))),
        Arc::new(FederatedTypeGraphCache::new()),
    )
}

fn federated() -> FederatedRequestAuthorizer {
    federated_over(analyzer(ParseBudgetSettings::default()))
}

fn named(document: &str, operation_name: Option<&str>) -> GraphQlOperation {
    GraphQlOperation {
        document: document.to_owned(),
        operation_name: operation_name.map(str::to_owned),
    }
}

async fn decide_operations(
    authorizer: &FederatedRequestAuthorizer,
    snapshot: &Arc<dyn PolicySnapshot>,
    enforcement: EnforcementMode,
    operations: &[GraphQlOperation],
) -> GraphQlAuthorization {
    let service = ServiceName::new("federation").unwrap();
    let path: NormalizedPath = PathNormalizer::normalize("/graphql").unwrap();
    let request = RouteRequest {
        snapshot,
        service: &service,
        enforcement,
        method: HttpMethod::Post,
        path: &path,
        request_id: Some("req-5-3"),
    };
    authorizer
        .authorize(&request, &principal(), operations)
        .await
}

fn traced(decided: GraphQlAuthorization) -> TracedAuthorization {
    match decided {
        GraphQlAuthorization::Decided(traced) => traced,
        GraphQlAuthorization::RateLimited => panic!("rate limited"),
    }
}

/// The decision on `document` in enforce mode, with the keys the decision log names.
async fn decide_with(
    authorizer: &FederatedRequestAuthorizer,
    snapshot: &Arc<dyn PolicySnapshot>,
    document: &str,
) -> (Authorization, Vec<String>) {
    let decided = decide_operations(
        authorizer,
        snapshot,
        EnforcementMode::Enforce,
        &[named(document, None)],
    )
    .await;
    let traced = traced(decided);
    (traced.authorization, traced.denied)
}

/// The decision on `document` by a fresh authorizer.
async fn decide(
    snapshot: &Arc<dyn PolicySnapshot>,
    document: &str,
) -> (Authorization, Vec<String>) {
    decide_with(&federated(), snapshot, document).await
}

fn allowed() -> Authorization {
    Authorization::Allowed(version())
}

fn denied(reason: DecisionReason) -> Authorization {
    Authorization::Denied(reason)
}

// AC1

#[tokio::test]
async fn the_stub_wildcard_allows_a_query_that_reaches_an_iam_entity() {
    let decided = decide(&snapshot(&["gql:stub:*"]), PROJECTS).await;

    assert_eq!(decided, (allowed(), Vec::new()));
}

// AC2

#[tokio::test]
async fn a_missing_key_denies_the_request_and_the_log_names_its_coordinate() {
    let decided = decide(&snapshot(&WITHOUT_PROJECT_NAME), PROJECTS).await;

    assert_eq!(
        decided,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
}

#[tokio::test]
async fn a_field_that_iam_shares_with_a_service_needs_the_key_of_that_service() {
    let grants = ["gql:stub:Query.projects", "gql:stub:Project.ownerRole"];

    let decided = decide(&snapshot(&grants), "{ projects { ownerRole { id } } }").await;

    assert_eq!(
        decided,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Role.id".to_owned()]
        )
    );
}

// AC3: a field owned by two subgraphs

#[tokio::test]
async fn a_field_owned_by_two_subgraphs_is_denied_with_the_key_of_only_one_owner() {
    let one = snapshot_over(SHARED, &["gql:stub:*"]);
    let both = snapshot_over(SHARED, &["gql:stub:*", "gql:billing:Project.id"]);
    let authorizer = federated();
    let document = "{ projects { id } }";

    let with_one = decide_with(&authorizer, &one, document).await;
    let with_both = decide_with(&authorizer, &both, document).await;

    assert_eq!(
        with_one,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:billing:Project.id".to_owned()]
        )
    );
    assert_eq!(with_both, (allowed(), Vec::new()));
}

// AC3: IAM root fields

#[tokio::test]
async fn an_iam_root_field_is_decided_by_the_iam_access_guard() {
    let holder = snapshot(&["gql:iam:Query.roles"]);
    let other = snapshot(&["gql:stub:*"]);
    let authorizer = federated();

    let allowed_by_guard = decide_with(&authorizer, &holder, "{ roles { name } }").await;
    let denied_by_guard = decide_with(&authorizer, &other, "{ roles { name } }").await;

    assert_eq!(allowed_by_guard, (allowed(), Vec::new()));
    assert_eq!(
        denied_by_guard,
        (denied(DecisionReason::PermissionMissing), Vec::new())
    );
}

#[tokio::test]
async fn an_iam_root_field_with_a_shared_field_needs_the_guard_and_the_service_key() {
    let both = snapshot(&["gql:iam:Query.roles", "gql:stub:Role.id"]);
    let guard_only = snapshot(&["gql:iam:Query.roles"]);
    let key_only = snapshot(&["gql:stub:*"]);
    let authorizer = federated();
    let document = "{ roles { id name } }";

    let with_both = decide_with(&authorizer, &both, document).await;
    let with_guard_only = decide_with(&authorizer, &guard_only, document).await;
    let with_key_only = decide_with(&authorizer, &key_only, document).await;

    assert_eq!(with_both, (allowed(), Vec::new()));
    assert_eq!(
        with_guard_only,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Role.id".to_owned()]
        )
    );
    assert_eq!(
        with_key_only,
        (denied(DecisionReason::PermissionMissing), Vec::new())
    );
}

// AC4: introspection

#[tokio::test]
async fn introspection_needs_the_introspection_key_of_every_subgraph() {
    let every = snapshot(&["gql:stub:__introspection", "gql:iam:__introspection"]);
    let one = snapshot(&["gql:stub:__introspection"]);
    let authorizer = federated();

    let with_every = decide_with(&authorizer, &every, INTROSPECTION).await;
    let with_one = decide_with(&authorizer, &one, INTROSPECTION).await;

    assert_eq!(with_every, (allowed(), Vec::new()));
    assert_eq!(
        with_one,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:iam:__introspection".to_owned()]
        )
    );
}

#[tokio::test]
async fn introspection_beside_a_field_needs_both_keys() {
    let snapshot = snapshot(&["gql:stub:*"]);

    let decided = decide(
        &snapshot,
        "{ __type(name: \"Project\") { name } projects { name } }",
    )
    .await;

    assert_eq!(
        decided,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:iam:__introspection".to_owned()]
        )
    );
}

// AC4: `_entities`, `_service` and unknown fields

#[rstest::rstest]
#[case::entities("query($r: [_Any!]!) { _entities(representations: $r) { __typename } }")]
#[case::entities_beside_a_field(
    "query($r: [_Any!]!) { projects { name } _entities(representations: $r) { ... on Project { name } } }"
)]
#[case::service("{ _service { sdl } }")]
#[case::unknown_root_field("{ invoices { id } }")]
#[case::unknown_nested_field("{ projects { missing } }")]
#[case::unknown_field_in_a_fragment("{ projects { ...P } } fragment P on Project { budget }")]
#[tokio::test]
async fn entities_service_and_unknown_fields_are_unknown_operations(#[case] document: &str) {
    let decided = decide(&snapshot(&["gql:stub:*", "gql:iam:*"]), document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

// QA-1 of issue #27: a federated subscription is an unknown operation whatever the supergraph
// defines, also when it has no subscription root at all

#[rstest::rstest]
#[case::known_field("subscription { projects { id } }", &["gql:stub:*", "gql:iam:*"])]
#[case::unknown_field("subscription { nosuchfield }", &["gql:stub:*", "gql:iam:*"])]
#[case::subject_without_keys("subscription { projects { id } }", &[])]
#[case::unknown_field_without_keys("subscription { nosuchfield }", &[])]
#[tokio::test]
async fn a_subscription_on_a_supergraph_without_a_subscription_root_is_an_unknown_operation(
    #[case] document: &str,
    #[case] grants: &[&str],
) {
    let decided = decide(&snapshot(grants), document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

// QA-5 of issue #27: the subscription is mapped before the document limits and the check for
// something to authorize, which would answer `permission_missing` over HTTP

#[rstest::rstest]
#[case::typename_only("subscription { __typename }".to_owned())]
#[case::depth_16(nested_subscription(16))]
#[case::depth_30(nested_subscription(30))]
#[tokio::test]
async fn a_subscription_with_nothing_to_authorize_or_past_the_depth_limit_is_an_unknown_operation(
    #[case] document: String,
    #[values(&["gql:stub:*", "gql:iam:*"], &[])] grants: &[&str],
) {
    let decided = decide(&snapshot(grants), &document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

/// A subscription of `depth` nested selection sets.
fn nested_subscription(depth: usize) -> String {
    format!(
        "subscription {}{}",
        "{ projects ".repeat(depth),
        "}".repeat(depth)
    )
}

#[tokio::test]
async fn the_named_subscription_of_a_document_of_two_is_an_unknown_operation() {
    let document = "query Q { projects { name } } subscription S { projects { id } }";

    let decided = decide_operations(
        &federated(),
        &snapshot(&["gql:stub:*"]),
        EnforcementMode::Enforce,
        &[named(document, Some("S"))],
    )
    .await;

    assert_eq!(
        traced(decided).authorization,
        denied(DecisionReason::UnknownOperation)
    );
}

#[rstest::rstest]
#[case::syntax_error("subscription { projects { id }")]
#[case::two_operations_without_a_name(
    "subscription S { projects { id } } query Q { projects { name } }"
)]
#[tokio::test]
async fn an_unreadable_subscription_document_stays_a_malformed_operation(#[case] document: &str) {
    let decided = decide(&snapshot(&["gql:stub:*"]), document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::MalformedOperation), Vec::new())
    );
}

#[tokio::test]
async fn a_field_that_no_subgraph_owns_is_an_unknown_operation() {
    let snapshot = snapshot_over(SHARED, &["gql:stub:*", "gql:billing:*"]);

    let decided = decide(&snapshot, "{ orphan { name } }").await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

// Fragments, aliases, inline fragments on interfaces and unions, variables

#[tokio::test]
async fn a_named_fragment_needs_the_keys_of_its_fields() {
    let document = "query { projects { ...P } } fragment P on Project { name ownerRole { id } }";

    let holder = decide(&snapshot(&["gql:stub:*"]), document).await;
    let other = decide(&snapshot(&WITHOUT_PROJECT_NAME), document).await;

    assert_eq!(holder, (allowed(), Vec::new()));
    assert_eq!(
        other,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
}

#[tokio::test]
async fn an_alias_needs_the_key_of_the_field_it_renames() {
    let document = "{ first: projects { title: name } second: projects { ownerRole { id } } }";

    let holder = decide(&snapshot(&["gql:stub:*"]), document).await;
    let other = decide(&snapshot(&WITHOUT_PROJECT_NAME), document).await;

    assert_eq!(holder, (allowed(), Vec::new()));
    assert_eq!(
        other,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
}

#[tokio::test]
async fn an_inline_fragment_on_an_interface_needs_the_keys_of_every_owner() {
    let document = "{ node(id: \"1\") { id ... on Project { name } } }";
    let stub_only = snapshot_over(SHARED, &["gql:stub:*"]);
    let both = snapshot_over(SHARED, &["gql:stub:*", "gql:billing:Node.id"]);
    let authorizer = federated();

    let with_stub_only = decide_with(&authorizer, &stub_only, document).await;
    let with_both = decide_with(&authorizer, &both, document).await;

    assert_eq!(
        with_stub_only,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:billing:Node.id".to_owned()]
        )
    );
    assert_eq!(with_both, (allowed(), Vec::new()));
}

#[tokio::test]
async fn an_inline_fragment_on_a_union_member_needs_its_owner_key() {
    let document = "{ owner { ... on Team { name } ... on User { name } } }";
    let holder = snapshot_over(SHARED, &["gql:billing:*"]);
    let other = snapshot_over(
        SHARED,
        &["gql:billing:Query.owner", "gql:billing:Team.name"],
    );
    let authorizer = federated();

    let with_every = decide_with(&authorizer, &holder, document).await;
    let without_user = decide_with(&authorizer, &other, document).await;

    assert_eq!(with_every, (allowed(), Vec::new()));
    assert_eq!(
        without_user,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:billing:User.name".to_owned()]
        )
    );
}

#[tokio::test]
async fn a_mutation_needs_the_key_of_its_owner() {
    let document = "mutation Pay($id: ID!) { pay(id: $id) }";

    let holder = decide(
        &snapshot_over(SHARED, &["gql:billing:Mutation.pay"]),
        document,
    )
    .await;
    let other = decide(&snapshot_over(SHARED, &["gql:stub:*"]), document).await;

    assert_eq!(holder, (allowed(), Vec::new()));
    assert_eq!(
        other,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:billing:Mutation.pay".to_owned()]
        )
    );
}

#[tokio::test]
async fn the_named_operation_with_variables_is_the_one_decided() {
    let document = "query Names($skip: Boolean!) { projects { name @skip(if: $skip) } } \
                    query Owners { projects { ownerRole { id } } }";
    let snapshot = snapshot(&WITHOUT_PROJECT_NAME);
    let authorizer = federated();

    let owners = decide_operations(
        &authorizer,
        &snapshot,
        EnforcementMode::Enforce,
        &[named(document, Some("Owners"))],
    )
    .await;
    let names = decide_operations(
        &authorizer,
        &snapshot,
        EnforcementMode::Enforce,
        &[named(document, Some("Names"))],
    )
    .await;

    assert_eq!(traced(owners).authorization, allowed());
    assert_eq!(
        traced(names).authorization,
        denied(DecisionReason::PermissionMissing)
    );
}

#[tokio::test]
async fn one_denied_operation_of_a_batch_denies_the_batch() {
    let snapshot = snapshot(&WITHOUT_PROJECT_NAME);

    let decided = decide_operations(
        &federated(),
        &snapshot,
        EnforcementMode::Enforce,
        &[
            named("{ projects { ownerRole { id } } }", None),
            named("{ projects { name } }", None),
        ],
    )
    .await;

    assert_eq!(
        traced(decided).authorization,
        denied(DecisionReason::PermissionMissing)
    );
}

// The document limits and refusals of the GraphQL routes

#[tokio::test]
async fn a_document_past_the_depth_limit_is_refused() {
    let depth = 20;
    let document = format!("{}{}", "{ projects ".repeat(depth), "}".repeat(depth));

    let decided = decide(&snapshot(&["gql:stub:*"]), &document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::LimitsExceeded), Vec::new())
    );
}

#[tokio::test]
async fn a_document_past_the_alias_limit_is_refused() {
    let aliases = (0..60).fold(String::new(), |mut text, index| {
        write!(text, "a{index}: projects {{ name }} ").unwrap();
        text
    });

    let decided = decide(&snapshot(&["gql:stub:*"]), &format!("{{ {aliases}}}")).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::LimitsExceeded), Vec::new())
    );
}

#[rstest::rstest]
#[case::typename_only("{ __typename }")]
#[case::not_graphql("{ projects { name }")]
#[tokio::test]
async fn a_document_with_nothing_to_authorize_is_malformed(#[case] document: &str) {
    let decided = decide(&snapshot(&["gql:stub:*"]), document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::MalformedOperation), Vec::new())
    );
}

#[tokio::test]
async fn a_large_document_is_decided_on_the_blocking_pool() {
    let padding = " ".repeat(BLOCKING_THRESHOLD_BYTES * 2);

    let decided = decide(&snapshot(&["gql:stub:*"]), &format!("{PROJECTS}{padding}")).await;

    assert_eq!(decided, (allowed(), Vec::new()));
}

// Failing closed

#[tokio::test]
async fn a_snapshot_without_a_supergraph_is_an_unknown_service() {
    let snapshot: Arc<dyn PolicySnapshot> = Arc::new(bare(&["gql:stub:*"]));

    let decided = decide(&snapshot, PROJECTS).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownService), Vec::new())
    );
}

#[tokio::test]
async fn a_supergraph_that_makes_no_graph_is_an_unknown_service() {
    let snapshot = snapshot_over("type {", &["gql:stub:*"]);

    let decided = decide(&snapshot, PROJECTS).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownService), Vec::new())
    );
}

#[tokio::test]
async fn without_an_analyzer_the_request_fails_closed() {
    let authorizer = FederatedRequestAuthorizer::new(
        Arc::new(bare_authorizer()),
        Arc::new(FederatedTypeGraphCache::new()),
    );

    let decided = decide_with(&authorizer, &snapshot(&["gql:stub:*"]), PROJECTS).await;

    assert_eq!(decided, (Authorization::Unavailable, Vec::new()));
}

/// An observer whose parse panics, so that the blocking task ends without an answer.
#[derive(Debug)]
struct Panicking;

impl ParseObserver for Panicking {
    fn parsed(&self, _site: ParseSite, _bytes: usize) {
        panic!("the parse of this document fails");
    }
}

#[tokio::test]
async fn a_blocking_parse_that_does_not_finish_fails_closed() {
    let authorizer =
        federated_over(analyzer(ParseBudgetSettings::default()).with_observer(Arc::new(Panicking)));
    let padding = " ".repeat(BLOCKING_THRESHOLD_BYTES * 2);

    let decided = decide_with(
        &authorizer,
        &snapshot(&["gql:stub:*"]),
        &format!("{PROJECTS}{padding}"),
    )
    .await;

    assert_eq!(decided, (Authorization::Unavailable, Vec::new()));
}

#[tokio::test]
async fn a_subject_over_its_parse_budget_is_rate_limited() {
    let authorizer = federated_over(analyzer(ParseBudgetSettings {
        misses_per_second: 1,
        bytes_per_second: 1_048_576,
    }));
    let snapshot = snapshot(&["gql:stub:*"]);
    let enforce = EnforcementMode::Enforce;

    let first = decide_operations(&authorizer, &snapshot, enforce, &[named(PROJECTS, None)]).await;
    let second = decide_operations(
        &authorizer,
        &snapshot,
        enforce,
        &[named("{ projects { name } }", None)],
    )
    .await;
    let cached = decide_operations(&authorizer, &snapshot, enforce, &[named(PROJECTS, None)]).await;

    assert_eq!(traced(first).authorization, allowed());
    assert_eq!(second, GraphQlAuthorization::RateLimited);
    assert_eq!(traced(cached).authorization, allowed());
}

#[tokio::test]
async fn a_route_in_audit_mode_forwards_what_enforce_mode_would_deny() {
    let decided = decide_operations(
        &federated(),
        &snapshot(&WITHOUT_PROJECT_NAME),
        EnforcementMode::Audit,
        &[named(PROJECTS, None)],
    )
    .await;

    let traced = traced(decided);
    assert_eq!(
        traced.authorization,
        Authorization::WouldDeny(DecisionReason::PermissionMissing)
    );
    assert_eq!(traced.denied, ["gql:stub:Project.name"]);
}

// The marks of the owner's catalogue

#[tokio::test]
async fn a_wildcard_never_covers_a_field_that_its_owner_marks_sensitive() {
    let wildcard = marked_snapshot(&["gql:stub:*"]);
    let explicit = marked_snapshot(&["gql:stub:*", "gql:stub:Project.name"]);
    let authorizer = federated();
    let document = "{ projects { name } }";

    let with_wildcard = decide_with(&authorizer, &wildcard, document).await;
    let with_explicit = decide_with(&authorizer, &explicit, document).await;

    assert_eq!(
        with_wildcard,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
    assert_eq!(with_explicit, (allowed(), Vec::new()));
}

fn gated(open: bool) -> FederatedRequestAuthorizer {
    let gate = Arc::new(AuditGate::new(
        Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        Duration::from_secs(5),
        10,
    ));
    if !open {
        gate.mark_channel_full();
    }
    let authorizer = bare_authorizer()
        .with_graphql(Arc::new(analyzer(ParseBudgetSettings::default())))
        .with_audit_gate(gate);
    FederatedRequestAuthorizer::new(
        Arc::new(authorizer),
        Arc::new(FederatedTypeGraphCache::new()),
    )
}

#[tokio::test]
async fn a_closed_audit_gate_refuses_a_field_that_its_owner_always_audits() {
    let snapshot = marked_snapshot(&["gql:stub:*"]);
    let document = "{ projects { ownerRole { id } } }";

    let refused = decide_with(&gated(false), &snapshot, document).await;
    let served = decide_with(&gated(true), &snapshot, document).await;

    assert_eq!(refused, (Authorization::AuditUnavailable, Vec::new()));
    assert_eq!(served, (allowed(), Vec::new()));
}

const PROJECT_NAME: &str = "{ projects { name } }";

const NODE_SECRET: &str = "{ node(id: \"1\") { secret } }";

/// The catalogue entry of `key` with the marks `[sensitive, audit_always]`, typed `return_type`
/// or untyped.
fn entry(key: &str, return_type: Option<&str>, marks: [bool; 2]) -> CatalogueEntryState {
    CatalogueEntryState {
        return_type: return_type.map(str::to_owned),
        ..CatalogueEntryState::untyped(key.to_owned(), marks)
    }
}

#[tokio::test]
async fn a_wildcard_never_covers_a_sensitive_field_whose_entry_carries_no_return_type() {
    let marks = vec![entry("gql:stub:Project.name", None, [true, false])];
    let wildcard = snapshot_marking(&["gql:stub:*"], marks.clone());
    let explicit = snapshot_marking(&["gql:stub:*", "gql:stub:Project.name"], marks);
    let authorizer = federated();
    let document = "{ projects { name } }";

    let with_wildcard = decide_with(&authorizer, &wildcard, document).await;
    let with_explicit = decide_with(&authorizer, &explicit, document).await;

    assert_eq!(
        with_wildcard,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
    assert_eq!(with_explicit, (allowed(), Vec::new()));
}

#[tokio::test]
async fn a_mark_on_one_active_version_of_a_key_is_kept() {
    let versions = vec![
        entry("gql:stub:Project.name", Some("String"), [false, false]),
        entry("gql:stub:Project.name", Some("String"), [true, false]),
    ];

    let decided = decide(
        &snapshot_marking(&["gql:stub:*"], versions),
        "{ projects { name } }",
    )
    .await;

    assert_eq!(
        decided,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
}

#[tokio::test]
async fn a_closed_audit_gate_refuses_an_always_audited_field_whose_entry_carries_no_return_type() {
    let snapshot = snapshot_marking(
        &["gql:stub:*"],
        vec![entry("gql:stub:Project.name", None, [false, true])],
    );
    let document = "{ projects { name } }";

    let refused = decide_with(&gated(false), &snapshot, document).await;
    let served = decide_with(&gated(true), &snapshot, document).await;

    assert_eq!(refused, (Authorization::AuditUnavailable, Vec::new()));
    assert_eq!(served, (allowed(), Vec::new()));
}

/// Removes `key` from the catalogue of the stub service.
fn drop_stub_key(catalogues: &mut Catalogues, key: &str) {
    catalogue_of(catalogues, "stub").retain(|entry| entry.key != key);
}

fn drop_project_name(catalogues: &mut Catalogues) {
    drop_stub_key(catalogues, "gql:stub:Project.name");
}

fn empty_stub_catalogue(catalogues: &mut Catalogues) {
    catalogue_of(catalogues, "stub").clear();
}

fn no_stub_catalogue(catalogues: &mut Catalogues) {
    catalogues.remove(&ServiceName::new("stub").unwrap());
}

fn drop_project_secret(catalogues: &mut Catalogues) {
    drop_stub_key(catalogues, "gql:stub:Project.secret");
}

#[rstest::rstest]
#[case::no_entry_for_the_key(STUB_AND_IAM, PROJECT_NAME, drop_project_name)]
#[case::empty_catalogue(STUB_AND_IAM, PROJECT_NAME, empty_stub_catalogue)]
#[case::no_catalogue_at_all(STUB_AND_IAM, PROJECT_NAME, no_stub_catalogue)]
#[case::no_entry_for_a_possible_type(SHARED, NODE_SECRET, drop_project_secret)]
#[tokio::test]
async fn a_field_without_an_entry_in_its_owners_catalogue_is_an_unknown_operation(
    #[case] text: &str,
    #[case] document: &str,
    #[case] edit: fn(&mut Catalogues),
) {
    let grants = ["gql:stub:*", "gql:billing:*"];
    let snapshot: Arc<dyn PolicySnapshot> =
        Arc::new(published_with(bare(&grants), "a1", text, edit));

    let decided = decide(&snapshot, document).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

#[rstest::rstest]
#[case::interface_field("{ node(id: \"1\") { secret } }")]
#[case::fragment_on_the_interface("{ node(id: \"1\") { ...N } } fragment N on Node { secret }")]
#[tokio::test]
async fn a_selection_through_an_interface_carries_the_marks_of_its_implementations(
    #[case] document: &str,
) {
    let snapshot: Arc<dyn PolicySnapshot> = Arc::new(published(
        bare(&["gql:stub:*", "gql:billing:*"]),
        "b2",
        SHARED,
        |stub| stub.push(entry("gql:stub:Project.secret", None, [true, false])),
    ));

    let decided = decide(&snapshot, document).await;

    assert_eq!(
        decided,
        (
            denied(DecisionReason::PermissionMissing),
            vec![
                "gql:billing:Node.secret".to_owned(),
                "gql:stub:Node.secret".to_owned()
            ]
        )
    );
}

#[tokio::test]
async fn a_selection_through_an_interface_needs_no_more_than_its_keys_when_no_mark_applies() {
    let snapshot = snapshot_over(SHARED, &["gql:stub:*", "gql:billing:*"]);

    let decided = decide(&snapshot, "{ node(id: \"1\") { secret } }").await;

    assert_eq!(decided, (allowed(), Vec::new()));
}

#[rstest::rstest]
#[case::enforce(EnforcementMode::Enforce, denied(DecisionReason::PermissionMissing))]
#[case::audit(
    EnforcementMode::Audit,
    Authorization::WouldDeny(DecisionReason::PermissionMissing)
)]
#[tokio::test]
async fn a_guard_denial_still_logs_the_missing_keys_of_the_services(
    #[case] mode: EnforcementMode,
    #[case] expected: Authorization,
) {
    let decided = decide_operations(
        &federated(),
        &snapshot(&["gql:stub:Query.projects"]),
        mode,
        &[named("{ roles { id name } }", None)],
    )
    .await;

    let traced = traced(decided);
    assert_eq!(traced.authorization, expected);
    assert_eq!(traced.denied, ["gql:stub:Role.id"]);
}

#[tokio::test]
async fn a_possible_type_without_the_field_of_its_interface_is_an_unknown_operation() {
    let text = SHARED.replace("  secret: String @join__field(graph: STUB)\n", "");
    let snapshot: Arc<dyn PolicySnapshot> = Arc::new(published(
        bare(&["gql:stub:*", "gql:billing:*"]),
        "e5",
        &text,
        |stub| stub.push(entry("gql:stub:Project.secret", None, [true, false])),
    ));

    let decided = decide(&snapshot, NODE_SECRET).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

/// A supergraph of `iam` and the stub service that share the entity `User` and its field `email`.
fn shared_with_iam() -> String {
    let header = SHARED.split("type Mutation").next().unwrap();
    let header = header.replace("  mutation: Mutation\n", "").replace(
        "BILLING @join__graph(name: \"billing\", url: \"http://billing:8080/graphql\")",
        "IAM @join__graph(name: \"iam\", url: \"http://iam:8080/graphql\")",
    );
    format!(
        "{header}type Query @join__type(graph: IAM) @join__type(graph: STUB) {{
  me: User @join__field(graph: STUB)
}}

type User @join__type(graph: IAM, key: \"id\") @join__type(graph: STUB, key: \"id\") {{
  email: String @join__field(graph: IAM) @join__field(graph: STUB)
  id: ID!
}}
"
    )
}

#[tokio::test]
async fn a_field_shared_with_iam_carries_the_marks_of_the_iam_catalogue() {
    let text = shared_with_iam();
    let marked = |catalogues: &mut Catalogues| {
        let iam = catalogue_of(catalogues, "iam");
        iam.extend(iam_catalogue());
        iam.push(entry("gql:iam:User.email", Some("String"), [true, false]));
    };
    let wildcard: Arc<dyn PolicySnapshot> =
        Arc::new(published_with(bare(&["gql:stub:*"]), "f6", &text, marked));
    let without_iam_entry: Arc<dyn PolicySnapshot> =
        Arc::new(published(bare(&["gql:stub:*"]), "f6", &text, |_stub| ()));
    let document = "{ me { email } }";

    let with_wildcard = decide(&wildcard, document).await;
    let unmarked = decide(&without_iam_entry, document).await;

    assert_eq!(
        with_wildcard,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:User.email".to_owned()]
        )
    );
    assert_eq!(unmarked, (allowed(), Vec::new()));
}
