//! The plans of federated operations, cached by operation and supergraph hash (Story 8.1 of
//! issue #27): an operation is parsed and planned once, each request then checks only the grants
//! of its subject, a new supergraph plans again, and the marks of the catalogues follow the
//! snapshot of each request.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use iam_domain::{
    AccessToken, AccessTokenParts, AnalyzedDocument, AssignmentScope, AssignmentState, ChunkId,
    CompiledRoleSet, DecisionReason, DocumentCache, DocumentKey, EnforcementMode, GrantStatus,
    HttpMethod, NormalizedPath, PathNormalizer, PermissionGrant, PolicySnapshot, RoleId,
    ServiceName, SessionId, SubjectId, SubjectRef, TokenId, TokenIdentity,
};
use shared_domain::Uuid;

use super::{
    Catalogues, FederatedRequestAuthorizer, SHARED, STUB_AND_IAM, WITHOUT_PROJECT_NAME, allowed,
    bare, bare_authorizer, denied, drop_project_name, named, published, published_with,
    stub_catalogue, traced,
};
use crate::fixtures::principal;
use crate::gateway::graphql_request::{
    GraphQlOperation, GraphQlRequestAnalyzer, ParseBudgetSettings, ParseObserver, ParseSite,
};
use crate::gateway::request_authorizer::federated::{
    FederatedAuthorizationPlan, FederatedPlanCache,
};
use crate::gateway::request_authorizer::{Authorization, RouteRequest};
use crate::gateway::snapshot_reads::FederatedTypeGraphCache;
use crate::principal::Principal;

/// The second user, whose role holds every stub key of the projects query but `Project.name`.
const OTHER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ef";

/// The role of [`OTHER`].
const OTHER_ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ee";

/// The query both subjects send: the stub's root field, a stub field and an IAM entity.
const PROJECTS: &str = "{ projects { name ownerRole { id } } }";

/// The documents and operation names of a request, with a supergraph hash.
type PlanKey = (Vec<(String, Option<String>)>, String);

fn key(operations: &[GraphQlOperation], hash: &str) -> PlanKey {
    let operations = operations
        .iter()
        .map(|operation| (operation.document.clone(), operation.operation_name.clone()))
        .collect();
    (operations, hash.to_owned())
}

/// The plans of every operation, for ever, with the lookups that found one and the inserts.
#[derive(Debug, Default)]
pub(super) struct MapPlanCache {
    plans: Mutex<HashMap<PlanKey, Arc<FederatedAuthorizationPlan>>>,
    hits: AtomicUsize,
    inserts: AtomicUsize,
}

impl MapPlanCache {
    pub(super) fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    pub(super) fn inserts(&self) -> usize {
        self.inserts.load(Ordering::SeqCst)
    }

    pub(super) fn plan(
        &self,
        operations: &[GraphQlOperation],
        hash: &str,
    ) -> Arc<FederatedAuthorizationPlan> {
        let plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&plans[&key(operations, hash)])
    }
}

impl FederatedPlanCache for MapPlanCache {
    fn get(
        &self,
        operations: &[GraphQlOperation],
        supergraph: &ChunkId,
    ) -> Option<Arc<FederatedAuthorizationPlan>> {
        let found = self
            .plans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key(operations, supergraph.as_str()))
            .cloned();
        self.hits
            .fetch_add(usize::from(found.is_some()), Ordering::SeqCst);
        found
    }

    fn contains(&self, operations: &[GraphQlOperation], supergraph: &ChunkId) -> bool {
        self.plans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&key(operations, supergraph.as_str()))
    }

    fn insert(
        &self,
        operations: &[GraphQlOperation],
        supergraph: &ChunkId,
        plan: Arc<FederatedAuthorizationPlan>,
    ) {
        self.inserts.fetch_add(1, Ordering::SeqCst);
        self.plans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key(operations, supergraph.as_str()), plan);
    }
}

/// A document cache that keeps nothing, so that every analysis parses its document.
#[derive(Debug)]
struct Forgetful;

impl DocumentCache for Forgetful {
    fn get(
        &self,
        _service: &ServiceName,
        _key: DocumentKey,
        _document: &str,
    ) -> Option<AnalyzedDocument> {
        None
    }

    fn insert(
        &self,
        _service: &ServiceName,
        _key: DocumentKey,
        _document: &str,
        _analyzed: AnalyzedDocument,
    ) {
    }
}

/// Counts the parses.
#[derive(Debug, Default)]
pub(super) struct Parses(AtomicUsize);

impl Parses {
    pub(super) fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl ParseObserver for Parses {
    fn parsed(&self, _site: ParseSite, _bytes: usize) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// An authorizer over `plans` whose analyses parse every document they see, counted in the
/// parses it returns.
fn planning(plans: &Arc<MapPlanCache>) -> (FederatedRequestAuthorizer, Arc<Parses>) {
    let parses = Arc::new(Parses::default());
    let analyzer = GraphQlRequestAnalyzer::new(Arc::new(Forgetful), ParseBudgetSettings::default())
        .with_observer(Arc::<Parses>::clone(&parses));
    let authorizer = FederatedRequestAuthorizer::new(
        Arc::new(bare_authorizer().with_graphql(Arc::new(analyzer))),
        Arc::new(FederatedTypeGraphCache::new()),
    )
    .with_plans(Arc::<MapPlanCache>::clone(plans));
    (authorizer, parses)
}

/// The principal of [`OTHER`].
pub(super) fn other() -> Principal {
    Principal::from(TokenIdentity::from(&AccessToken::new(AccessTokenParts {
        subject: SubjectId::User(Uuid::parse(OTHER).unwrap()),
        session: Some(SessionId::new("session-2").unwrap()),
        token_id: TokenId::new("jti-2").unwrap(),
        roles: vec!["ROLE_USER".to_owned()],
        issued_at: SystemTime::UNIX_EPOCH,
        expires_at: SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_mins(15))
            .unwrap(),
    })))
}

/// The golden supergraph under `hash`: the first user holds `gql:stub:*` and [`OTHER`] every stub
/// key of [`PROJECTS`] but `Project.name`; `edit` changes the catalogues.
pub(super) fn two_subjects(
    hash: &str,
    edit: impl FnOnce(&mut Catalogues),
) -> Arc<dyn PolicySnapshot> {
    let role = RoleId::parse(OTHER_ROLE).unwrap();
    let set = CompiledRoleSet::compile(
        WITHOUT_PROJECT_NAME
            .iter()
            .map(|raw| (PermissionGrant::parse(raw).unwrap(), GrantStatus::Active)),
    );
    let snapshot = bare(&["gql:stub:*"])
        .with_assignments(
            SubjectRef::user(Uuid::parse(OTHER).unwrap()),
            vec![AssignmentState {
                role,
                scope: AssignmentScope::Global,
                expires_at_micros: None,
            }],
        )
        .with_role_set(role, set);
    Arc::new(published_with(snapshot, hash, STUB_AND_IAM, edit))
}

/// The decision of `principal` on `operations` in enforce mode, with the keys the log names.
pub(super) async fn decide_as(
    authorizer: &FederatedRequestAuthorizer,
    snapshot: &Arc<dyn PolicySnapshot>,
    principal: &Principal,
    operations: &[GraphQlOperation],
) -> (Authorization, Vec<String>) {
    let service = ServiceName::new("federation").unwrap();
    let path: NormalizedPath = PathNormalizer::normalize("/graphql").unwrap();
    let request = RouteRequest {
        snapshot,
        service: &service,
        enforcement: EnforcementMode::Enforce,
        method: HttpMethod::Post,
        path: &path,
        request_id: Some("req-8-1"),
    };
    let traced = traced(authorizer.authorize(&request, principal, operations).await);
    (traced.authorization, traced.denied)
}

fn keys(plan: &FederatedAuthorizationPlan) -> Vec<String> {
    plan.keys().iter().map(ToString::to_string).collect()
}

// AC1

#[tokio::test]
async fn an_operation_of_two_subjects_is_parsed_and_planned_once_and_each_is_decided_by_its_grants()
{
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, parses) = planning(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());
    let operations = [named(PROJECTS, None)];

    let first = decide_as(&authorizer, &snapshot, &principal(), &operations).await;
    let second = decide_as(&authorizer, &snapshot, &other(), &operations).await;

    assert_eq!(first, (allowed(), Vec::new()));
    assert_eq!(
        second,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
    assert_eq!(parses.count(), 1);
    assert_eq!((plans.inserts(), plans.hits()), (1, 1));
    assert_eq!(
        keys(&plans.plan(&operations, "a1")),
        [
            "gql:stub:Project.name",
            "gql:stub:Project.ownerRole",
            "gql:stub:Query.projects",
            "gql:stub:Role.id",
        ]
    );
}

// AC2

#[tokio::test]
async fn a_new_supergraph_hash_plans_the_operation_again_and_never_reads_the_old_plan() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, parses) = planning(&plans);
    let operations = [named(PROJECTS, None)];

    let old = decide_as(
        &authorizer,
        &two_subjects("a1", |_catalogues| ()),
        &principal(),
        &operations,
    )
    .await;
    let new = decide_as(
        &authorizer,
        &two_subjects("a2", |_catalogues| ()),
        &principal(),
        &operations,
    )
    .await;

    assert_eq!(
        (old, new),
        ((allowed(), Vec::new()), (allowed(), Vec::new()))
    );
    assert_eq!(parses.count(), 2);
    assert_eq!((plans.inserts(), plans.hits()), (2, 0));
    assert!(!Arc::ptr_eq(
        &plans.plan(&operations, "a1"),
        &plans.plan(&operations, "a2")
    ));
}

// AC3

#[tokio::test]
async fn skip_and_include_count_every_field_so_one_plan_serves_every_value_of_the_variables() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, parses) = planning(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());
    let operations = [named(
        "query Q($hide: Boolean!) { projects { name @skip(if: $hide) \
         ownerRole @include(if: $hide) { id } } }",
        Some("Q"),
    )];

    let holder = decide_as(&authorizer, &snapshot, &principal(), &operations).await;
    let without_name = decide_as(&authorizer, &snapshot, &other(), &operations).await;

    assert_eq!(holder, (allowed(), Vec::new()));
    assert_eq!(
        without_name,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
    assert_eq!((parses.count(), plans.inserts(), plans.hits()), (1, 1, 1));
    assert_eq!(
        keys(&plans.plan(&operations, "a1")),
        [
            "gql:stub:Project.name",
            "gql:stub:Project.ownerRole",
            "gql:stub:Query.projects",
            "gql:stub:Role.id",
        ]
    );
}

// The marks of the catalogues follow the snapshot of each request

#[tokio::test]
async fn a_cached_plan_reads_the_marks_and_entries_of_the_catalogue_of_each_snapshot() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, parses) = planning(&plans);
    let unmarked = two_subjects("a1", |_catalogues| ());
    let sensitive = two_subjects("a1", |catalogues| {
        super::catalogue_of(catalogues, "stub").extend(stub_catalogue());
    });
    let without_entry = two_subjects("a1", drop_project_name);
    let operations = [named("{ projects { name } }", None)];
    let user = principal();

    let before = decide_as(&authorizer, &unmarked, &user, &operations).await;
    let marked = decide_as(&authorizer, &sensitive, &user, &operations).await;
    let missing = decide_as(&authorizer, &without_entry, &user, &operations).await;
    let again = decide_as(&authorizer, &unmarked, &user, &operations).await;

    assert_eq!(before, (allowed(), Vec::new()));
    assert_eq!(
        marked,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
    assert_eq!(
        missing,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
    assert_eq!(again, before);
    assert_eq!((parses.count(), plans.inserts(), plans.hits()), (1, 1, 3));
}

#[tokio::test]
async fn a_plan_keeps_its_resolution_for_the_snapshot_it_was_resolved_on() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, _parses) = planning(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());
    let newer = two_subjects("a1", |_catalogues| ());
    let operations = [named("{ projects { name } }", None)];
    decide_as(&authorizer, &snapshot, &principal(), &operations).await;
    let plan = plans.plan(&operations, "a1");

    let first = plan.required(&snapshot).unwrap();
    let second = plan.required(&snapshot).unwrap();
    let other = plan.required(&newer).unwrap();
    let back = plan.required(&snapshot).unwrap();

    assert!(Arc::ptr_eq(&first, &second));
    assert!(!Arc::ptr_eq(&second, &other));
    assert!(!Arc::ptr_eq(&other, &back));
}

#[tokio::test]
async fn a_refused_plan_is_cached_and_refuses_every_request_as_an_unknown_operation() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, parses) = planning(&plans);
    let snapshot: Arc<dyn PolicySnapshot> =
        Arc::new(published(bare(&["gql:stub:*"]), "b2", SHARED, |_stub| ()));
    let operations = [named("{ orphan { name } }", None)];

    let first = decide_as(&authorizer, &snapshot, &principal(), &operations).await;
    let second = decide_as(&authorizer, &snapshot, &principal(), &operations).await;

    let unknown = (denied(DecisionReason::UnknownOperation), Vec::new());
    assert_eq!((first, second), (unknown.clone(), unknown));
    assert_eq!((parses.count(), plans.hits()), (1, 1));
    let plan = plans.plan(&operations, "b2");
    assert!(plan.is_refused());
    assert_eq!(keys(&plan), Vec::<String>::new());
    assert_eq!(plan.iam_root_fields(), Vec::<String>::new());
}

#[tokio::test]
async fn the_plan_of_an_iam_root_field_names_it_for_the_guard_and_needs_no_key() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, _parses) = planning(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());
    let operations = [named("{ roles { name } }", None)];

    let decided = decide_as(&authorizer, &snapshot, &principal(), &operations).await;

    assert_eq!(
        decided,
        (denied(DecisionReason::PermissionMissing), Vec::new())
    );
    let plan = plans.plan(&operations, "a1");
    assert!(!plan.is_refused());
    assert_eq!(keys(&plan), Vec::<String>::new());
    assert_eq!(plan.iam_root_fields(), ["Query.roles"]);
}

#[tokio::test]
async fn a_request_that_cannot_be_planned_caches_nothing() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, _parses) = planning(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());

    let decided = decide_as(
        &authorizer,
        &snapshot,
        &principal(),
        &[named("{ projects { nope } }", None)],
    )
    .await;

    assert_eq!(decided.0, denied(DecisionReason::UnknownOperation));
    assert_eq!(plans.inserts(), 0);
}
