use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use async_graphql::{EmptySubscription, Object, Request, Schema, Value};
use iam_domain::{
    AccessToken, AccessTokenParts, AssignmentScope, CompiledRoleSet, GrantStatus,
    GraphQlSchemaParser as _, PermissionGrant, RoleAssignment, RoleId, ServiceCatalog, ServiceName,
    SessionId, SubjectId, SubjectPolicy, SubjectRef, TokenId, TokenIdentity,
};
use rstest::rstest;
use shared_domain::Uuid;
use test_support::bus::FakeCommandBus;
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::policy_epoch::seeded_policy_epoch;
use test_support::policy_read::FakePolicyReadRepository;
use test_support::token::FakeTokenRepository;

use super::{GraphQlRequestId, IamAuthorizationExtension, selected_fields};
use crate::access_decision_service::AccessDecisionService;
use crate::command::record_rejected_attempt::RecordRejectedAttemptCommand;
use crate::error::IamError;
use crate::graphql::AsyncGraphQlSchemaParser;
use crate::iam_access_guard::IamAccessGuard;
use crate::principal::Principal;
use crate::service_catalog_loader::ServiceCatalogLoader;
use iam_domain::PolicyReadRepository;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const NOW: u64 = 1_800_000_000;
const IAM_SDL: &str =
    "type Query { roles: String validateAccess: String } type Mutation { createRole: String }";

type Recorded = Arc<Mutex<Vec<RecordRejectedAttemptCommand>>>;

#[derive(async_graphql::InputObject)]
struct Check {
    service: String,
}

struct Query;

#[Object]
impl Query {
    async fn roles(&self) -> &str {
        "roles"
    }

    async fn validate_access(&self, input: Option<Check>) -> &str {
        drop(input);
        "validated"
    }

    async fn resolve_token(&self, input: Option<Check>) -> &str {
        drop(input);
        "resolved"
    }

    async fn example(&self) -> &str {
        "example"
    }

    async fn trusted_documents(&self) -> &str {
        "listed"
    }

    async fn subgraphs(&self) -> &str {
        "listed"
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn create_role(&self) -> &str {
        "created"
    }

    async fn register_trusted_document(&self) -> &str {
        "registered"
    }

    async fn remove_trusted_document(&self) -> &str {
        "removed"
    }

    async fn register_subgraph(&self) -> &str {
        "registered"
    }

    async fn remove_subgraph(&self) -> &str {
        "removed"
    }
}

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn user() -> SubjectRef {
    SubjectRef::user(Uuid::parse(USER).unwrap())
}

fn principal() -> Principal {
    Principal::from(TokenIdentity::from(&AccessToken::new(AccessTokenParts {
        subject: SubjectId::User(Uuid::parse(USER).unwrap()),
        session: Some(SessionId::new("session-1").unwrap()),
        token_id: TokenId::new("jti-1").unwrap(),
        roles: Vec::new(),
        issued_at: at(NOW - 60),
        expires_at: at(NOW + 840),
    })))
}

fn holding(grants: &[&str]) -> SubjectPolicy {
    let role = RoleId::parse("00000000-0000-7000-8000-000000000101").unwrap();
    let grants = grants
        .iter()
        .map(|raw| (PermissionGrant::parse(raw).unwrap(), GrantStatus::Active));
    SubjectPolicy::new(
        seeded_policy_epoch(),
        vec![RoleAssignment::new(role, AssignmentScope::Global, None)],
        BTreeMap::from([(role, CompiledRoleSet::compile(grants))]),
    )
}

fn schema(grants: &[&str]) -> (Schema<Query, Mutation, EmptySubscription>, Recorded) {
    let graph = AsyncGraphQlSchemaParser.parse(IAM_SDL).unwrap();
    let catalog = ServiceCatalog::new(
        ServiceName::iam().clone(),
        seeded_policy_epoch(),
        Vec::new(),
        vec![graph],
    );
    let policy: Arc<dyn PolicyReadRepository> = Arc::new(
        FakePolicyReadRepository::new()
            .with_catalog(catalog)
            .with_subject(user(), holding(grants)),
    );
    let decisions = AccessDecisionService::new(
        Arc::new(FakeTokenRepository::new()),
        ServiceCatalogLoader::new(Arc::clone(&policy)),
        policy,
        Arc::new(FixedClock::at(at(NOW))),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );
    let recorded: Recorded = Arc::default();
    let sink = Arc::clone(&recorded);
    let bus = FakeCommandBus::handling::<RecordRejectedAttemptCommand, _>(move |command| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(command);
        Ok::<(), IamError>(())
    });
    let guard = Arc::new(IamAccessGuard::new(Arc::new(decisions), Arc::new(bus)));
    let schema = Schema::build(Query, Mutation, EmptySubscription)
        .extension(IamAuthorizationExtension::new(guard))
        .finish();
    (schema, recorded)
}

fn request(query: &str, caller: Option<Principal>) -> Request {
    Request::new(query).data(caller)
}

fn code(response: &async_graphql::Response) -> Option<String> {
    let error = response.errors.first()?;
    let extensions = error.extensions.as_ref()?;
    let Value::String(code) = extensions.get("code")? else {
        return None;
    };
    Some(code.clone())
}

fn recorded_actions(recorded: &Recorded) -> Vec<String> {
    recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|command| command.action.as_str().to_owned())
        .collect()
}

fn names(query: &str, operation: Option<&str>) -> Vec<String> {
    let mut request = Request::new(query);
    request.operation_name = operation.map(str::to_owned);
    selected_fields(&request).coordinates
}

fn services_of(query: &str, variables: serde_json::Value) -> Vec<String> {
    let request = Request::new(query).variables(async_graphql::Variables::from_json(variables));
    selected_fields(&request).services
}

#[tokio::test]
async fn an_iam_field_without_a_principal_is_unauthenticated_and_nothing_runs() {
    let (schema, recorded) = schema(&["gql:iam:*"]);

    let response = schema.execute(request("{ roles }", None)).await;

    assert_eq!(code(&response).as_deref(), Some("UNAUTHENTICATED"));
    assert_eq!(response.data, Value::Null);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[tokio::test]
async fn a_request_without_principal_data_is_unauthenticated() {
    let (schema, _recorded) = schema(&["gql:iam:*"]);

    let response = schema.execute(Request::new("{ roles }")).await;

    assert_eq!(code(&response).as_deref(), Some("UNAUTHENTICATED"));
}

#[tokio::test]
async fn a_document_of_template_fields_runs_without_a_token() {
    let (schema, recorded) = schema(&[]);

    let response = schema.execute(request("{ example }", None)).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        serde_json::json!({"example": "example"})
    );
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[tokio::test]
async fn a_caller_without_the_key_is_forbidden_and_the_refusal_is_audited() {
    let (schema, recorded) = schema(&["gql:iam:Query.roles"]);

    let response = schema
        .execute(request("mutation { createRole }", Some(principal())))
        .await;

    assert_eq!(code(&response).as_deref(), Some("FORBIDDEN"));
    assert_eq!(response.data, Value::Null);
    assert_eq!(recorded_actions(&recorded), ["role.create"]);
}

#[tokio::test]
async fn a_template_field_beside_an_iam_field_does_not_escape_the_check() {
    let (schema, recorded) = schema(&[]);

    let response = schema
        .execute(request("{ example roles }", Some(principal())))
        .await;

    assert_eq!(code(&response).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["role.list"]);
}

#[tokio::test]
async fn a_caller_holding_the_key_runs_the_document() {
    let (schema, recorded) = schema(&["gql:iam:Query.roles"]);

    let response = schema
        .execute(request("{ roles example }", Some(principal())))
        .await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[tokio::test]
async fn token_validation_needs_the_reserved_key() {
    let (schema, recorded) = schema(&["gql:iam:*"]);

    let response = schema
        .execute(request("{ validateAccess }", Some(principal())))
        .await;

    assert_eq!(code(&response).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["access.validate"]);
}

#[tokio::test]
async fn a_document_that_does_not_parse_is_left_to_execution() {
    let (schema, recorded) = schema(&[]);

    let response = schema.execute(request("{ roles", None)).await;

    assert_ne!(response.errors, Vec::new());
    assert_ne!(code(&response).as_deref(), Some("UNAUTHENTICATED"));
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[rstest]
#[case::plain("{ roles }", None, &["Query.roles"])]
#[case::alias("{ mine: roles }", None, &["Query.roles"])]
#[case::template_only("{ example }", None, &[])]
#[case::mutation("mutation { createRole }", None, &["Mutation.createRole"])]
#[case::same_name_other_root("mutation { roles }", None, &[])]
#[case::inline_fragment("{ ... on Query { roles } }", None, &["Query.roles"])]
#[case::fragment_spread(
    "{ ...Fields } fragment Fields on Query { roles validateAccess }",
    None,
    &["Query.roles", "Query.validateAccess"]
)]
#[case::nested_fragment(
    "{ ...A } fragment A on Query { ...B } fragment B on Query { roles }",
    None,
    &["Query.roles"]
)]
#[case::fragment_cycle(
    "{ ...A } fragment A on Query { roles ...B } fragment B on Query { ...A }",
    None,
    &["Query.roles"]
)]
#[case::unknown_fragment("{ ...Missing example }", None, &[])]
#[case::repeated("{ roles again: roles }", None, &["Query.roles"])]
#[case::subscription("subscription { roles }", None, &[])]
#[case::named_operation(
    "query A { example } query B { roles }",
    Some("A"),
    &[]
)]
#[case::other_named_operation(
    "query A { example } query B { roles }",
    Some("B"),
    &["Query.roles"]
)]
#[case::unknown_operation_name(
    "query A { example } query B { roles }",
    Some("C"),
    &["Query.roles"]
)]
#[case::unnamed_operations(
    "query A { example } query B { roles }",
    None,
    &["Query.roles"]
)]
#[case::malformed("{ roles", None, &[])]
fn the_selected_iam_root_fields_are_collected(
    #[case] query: &str,
    #[case] operation: Option<&str>,
    #[case] expected: &[&str],
) {
    assert_eq!(names(query, operation), expected);
}

#[tokio::test]
async fn a_service_validates_over_graphql_only_for_the_service_it_holds_the_key_of() {
    let (schema, recorded) = schema(&["iam:validate:core"]);

    let own = schema
        .execute(request(
            r#"{ validateAccess(input: {service: "core"}) }"#,
            Some(principal()),
        ))
        .await;
    let other = schema
        .execute(request(
            r#"{ validateAccess(input: {service: "payment"}) }"#,
            Some(principal()),
        ))
        .await;

    assert!(own.errors.is_empty(), "{:?}", own.errors);
    assert_eq!(code(&other).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["access.validate"]);
}

#[tokio::test]
async fn the_service_of_a_variable_is_checked_like_an_inline_one() {
    let (schema, recorded) = schema(&["iam:validate:core"]);
    let query = "query($check: Check) { validateAccess(input: $check) }";
    let variables = |service: &str| {
        async_graphql::Variables::from_json(serde_json::json!({"check": {"service": service}}))
    };

    let own = schema
        .execute(request(query, Some(principal())).variables(variables("core")))
        .await;
    let other = schema
        .execute(request(query, Some(principal())).variables(variables("payment")))
        .await;

    assert!(own.errors.is_empty(), "{:?}", own.errors);
    assert_eq!(code(&other).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["access.validate"]);
}

#[tokio::test]
async fn the_wildcard_validates_for_any_service_over_graphql() {
    let (schema, recorded) = schema(&["iam:validate:*"]);

    let response = schema
        .execute(request(
            r#"{ validateAccess(input: {service: "payment"}) }"#,
            Some(principal()),
        ))
        .await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[rstest]
#[case::inline(r#"{ validateAccess(input: {service: "core"}) }"#, serde_json::json!({}), &["core"])]
#[case::list(r#"{ validateAccess(input: [{service: "core"}, {service: "payment"}]) }"#, serde_json::json!({}), &["core", "payment"])]
#[case::variable(
    "query($c: Check) { validateAccess(input: $c) }",
    serde_json::json!({"c": {"service": "payment"}}),
    &["payment"]
)]
#[case::missing_variable("query($c: Check) { validateAccess(input: $c) }", serde_json::json!({}), &[""])]
#[case::default_variable(
    r#"query($c: Check = {service: "payment"}) { validateAccess(input: $c) }"#,
    serde_json::json!({}),
    &["payment"]
)]
#[case::default_variable_overridden(
    r#"query($c: Check = {service: "payment"}) { validateAccess(input: $c) }"#,
    serde_json::json!({"c": {"service": "core"}}),
    &["core"]
)]
#[case::default_inside_a_literal(
    r#"query($s: String = "payment") { validateAccess(input: {service: $s}) }"#,
    serde_json::json!({}),
    &["payment"]
)]
#[case::a_check_without_a_service(r#"{ validateAccess(input: {other: "core"}) }"#, serde_json::json!({}), &[""])]
#[case::a_check_with_a_service_that_is_not_text("{ validateAccess(input: {service: 5}) }", serde_json::json!({}), &[""])]
#[case::token_resolution_names_no_service(r#"{ resolveToken(input: {credential: "t"}) }"#, serde_json::json!({}), &[])]
#[case::token_resolution_with_a_missing_variable("query($c: Check) { resolveToken(input: $c) }", serde_json::json!({}), &[""])]
#[case::token_resolution_with_a_default(r#"query($c: Check = {service: "x"}) { resolveToken(input: $c) }"#, serde_json::json!({}), &[])]
#[case::no_arguments("{ validateAccess }", serde_json::json!({}), &[])]
#[case::a_field_that_is_not_a_decision_field(r#"mutation { createRole(input: {service: "core"}) }"#, serde_json::json!({}), &[])]
fn the_services_of_the_decision_fields_are_read_from_their_arguments(
    #[case] query: &str,
    #[case] variables: serde_json::Value,
    #[case] expected: &[&str],
) {
    assert_eq!(services_of(query, variables), expected);
}

#[tokio::test]
async fn a_default_variable_is_resolved_like_an_inline_value() {
    let query = r#"query($c: Check = {service: "payment"}) { validateAccess(input: $c) }"#;
    let (holding_payment, recorded) = schema(&["iam:validate:payment"]);
    let (holding_core, _recorded) = schema(&["iam:validate:core"]);

    let allowed = holding_payment
        .execute(request(query, Some(principal())))
        .await;
    let refused = holding_core
        .execute(request(query, Some(principal())))
        .await;

    assert!(allowed.errors.is_empty(), "{:?}", allowed.errors);
    assert_eq!(code(&refused).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[tokio::test]
async fn a_variable_that_resolves_nowhere_is_forbidden_unless_the_caller_holds_the_wildcard() {
    let query = "query($c: Check) { validateAccess(input: $c) }";
    let (holding_core, recorded) = schema(&["iam:validate:core"]);

    let refused = holding_core
        .execute(request(query, Some(principal())))
        .await;

    assert_eq!(code(&refused).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["access.validate"]);
}

#[tokio::test]
async fn a_check_that_names_no_service_is_forbidden_unless_the_caller_holds_the_wildcard() {
    let query = r#"{ validateAccess(input: {other: "core"}) }"#;
    let (holding_core, recorded) = schema(&["iam:validate:core"]);
    let (wildcard, _recorded) = schema(&["iam:validate:*"]);

    let refused = holding_core
        .execute(request(query, Some(principal())))
        .await;
    let admitted = wildcard.execute(request(query, Some(principal()))).await;

    assert_eq!(code(&refused).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["access.validate"]);
    assert_eq!(code(&admitted), None);
}

#[tokio::test]
async fn an_inline_list_of_the_services_the_caller_holds_keys_of_passes_the_extension() {
    let (schema, _recorded) = schema(&["iam:validate:core", "iam:validate:payment"]);

    let response = schema
        .execute(request(
            r#"{ validateAccess(input: [{service: "core"}, {service: "payment"}]) }"#,
            Some(principal()),
        ))
        .await;

    // The test schema takes one check, so execution refuses the list; the extension let it through.
    assert_ne!(code(&response).as_deref(), Some("FORBIDDEN"));
}

#[tokio::test]
async fn token_resolution_with_an_unresolved_variable_needs_the_wildcard() {
    let query = "query($c: Check) { resolveToken(input: $c) }";
    let (holding_core, recorded) = schema(&["iam:validate:core"]);

    let refused = holding_core
        .execute(request(query, Some(principal())))
        .await;

    assert_eq!(code(&refused).as_deref(), Some("FORBIDDEN"));
    assert_eq!(recorded_actions(&recorded), ["token.resolve"]);
}

#[tokio::test]
async fn the_refusal_of_a_forbidden_root_field_carries_the_request_id_of_the_request() {
    let (schema, recorded) = schema(&["gql:iam:Query.role"]);
    let forbidden =
        GraphQlRequestId::attach(request("{ roles }", Some(principal())), Some("req-9"));

    let response = schema.execute(forbidden).await;

    assert_eq!(code(&response).as_deref(), Some("FORBIDDEN"));
    let ids: Vec<_> = recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|command| command.request_id.as_ref().map(|id| id.as_str().to_owned()))
        .collect();
    assert_eq!(ids, [Some("req-9".to_owned())]);
}

#[test]
fn a_request_without_an_id_stays_as_it_is_and_one_with_an_id_carries_it() {
    let bare = GraphQlRequestId::attach(request("{ roles }", Some(principal())), None);
    let named = GraphQlRequestId::attach(request("{ roles }", Some(principal())), Some("req-3"));

    assert_eq!(GraphQlRequestId::of(&bare), None);
    assert_eq!(GraphQlRequestId::of(&named), Some("req-3"));
    let id = GraphQlRequestId("req-4".to_owned());
    assert_eq!(id.as_str(), "req-4");
}

#[rstest]
#[case::list("{ trustedDocuments }", &["iam:trusted-document:write"], "trusted_document.list")]
#[case::register("mutation { registerTrustedDocument }", &["iam:trusted-document:read"], "trusted_document.register")]
#[case::remove("mutation { removeTrustedDocument }", &["iam:trusted-document:read"], "trusted_document.remove")]
#[case::register_without_keys("mutation { registerTrustedDocument }", &[], "trusted_document.register")]
#[case::catalogue_wildcard_is_not_enough("mutation { removeTrustedDocument }", &["gql:iam:*"], "trusted_document.remove")]
#[tokio::test]
async fn a_trusted_document_field_without_its_reserved_key_is_forbidden_and_does_not_run(
    #[case] query: &str,
    #[case] grants: &[&str],
    #[case] action: &str,
) {
    let (schema, recorded) = schema(grants);

    let response = schema.execute(request(query, Some(principal()))).await;

    assert_eq!(code(&response).as_deref(), Some("FORBIDDEN"));
    assert_eq!(response.data, Value::Null);
    assert_eq!(recorded_actions(&recorded), [action]);
}

#[rstest]
#[case::list("{ trustedDocuments }", "iam:trusted-document:read", "listed")]
#[case::register(
    "mutation { registerTrustedDocument }",
    "iam:trusted-document:write",
    "registered"
)]
#[case::remove(
    "mutation { removeTrustedDocument }",
    "iam:trusted-document:write",
    "removed"
)]
#[tokio::test]
async fn a_trusted_document_field_runs_for_a_holder_of_its_reserved_key(
    #[case] query: &str,
    #[case] grant: &str,
    #[case] answer: &str,
) {
    let (schema, recorded) = schema(&[grant]);

    let response = schema.execute(request(query, Some(principal()))).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    assert_eq!(data.as_object().unwrap().values().next().unwrap(), answer);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[rstest]
#[case::list("{ trustedDocuments }")]
#[case::register("mutation { registerTrustedDocument }")]
#[case::remove("mutation { removeTrustedDocument }")]
#[tokio::test]
async fn a_trusted_document_field_without_a_principal_is_unauthenticated(#[case] query: &str) {
    let (schema, recorded) = schema(&["iam:trusted-document:read", "iam:trusted-document:write"]);

    let response = schema.execute(request(query, None)).await;

    assert_eq!(code(&response).as_deref(), Some("UNAUTHENTICATED"));
    assert_eq!(response.data, Value::Null);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[rstest]
#[case::list("{ subgraphs }", &["iam:subgraph:write"], "subgraph.list")]
#[case::register("mutation { registerSubgraph }", &["iam:subgraph:read"], "subgraph.register")]
#[case::remove("mutation { removeSubgraph }", &["iam:subgraph:read"], "subgraph.remove")]
#[case::register_without_keys("mutation { registerSubgraph }", &[], "subgraph.register")]
#[case::catalogue_wildcard_is_not_enough("mutation { removeSubgraph }", &["gql:iam:*"], "subgraph.remove")]
#[tokio::test]
async fn a_subgraph_field_without_its_reserved_key_is_forbidden_and_does_not_run(
    #[case] query: &str,
    #[case] grants: &[&str],
    #[case] action: &str,
) {
    let (schema, recorded) = schema(grants);

    let response = schema.execute(request(query, Some(principal()))).await;

    assert_eq!(code(&response).as_deref(), Some("FORBIDDEN"));
    assert_eq!(response.data, Value::Null);
    assert_eq!(recorded_actions(&recorded), [action]);
}

#[rstest]
#[case::list("{ subgraphs }", "iam:subgraph:read", "listed")]
#[case::register("mutation { registerSubgraph }", "iam:subgraph:write", "registered")]
#[case::remove("mutation { removeSubgraph }", "iam:subgraph:write", "removed")]
#[tokio::test]
async fn a_subgraph_field_runs_for_a_holder_of_its_reserved_key(
    #[case] query: &str,
    #[case] grant: &str,
    #[case] answer: &str,
) {
    let (schema, recorded) = schema(&[grant]);

    let response = schema.execute(request(query, Some(principal()))).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    assert_eq!(data.as_object().unwrap().values().next().unwrap(), answer);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}

#[rstest]
#[case::list("{ subgraphs }")]
#[case::register("mutation { registerSubgraph }")]
#[case::remove("mutation { removeSubgraph }")]
#[tokio::test]
async fn a_subgraph_field_without_a_principal_is_unauthenticated(#[case] query: &str) {
    let (schema, recorded) = schema(&["iam:subgraph:read", "iam:subgraph:write"]);

    let response = schema.execute(request(query, None)).await;

    assert_eq!(code(&response).as_deref(), Some("UNAUTHENTICATED"));
    assert_eq!(response.data, Value::Null);
    assert_eq!(recorded_actions(&recorded), Vec::<String>::new());
}
