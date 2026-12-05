//! The bindings of the subgraphs published with the supergraph (ADR 0034, Story 8.4): the
//! `supergraph/manifest` record of the policy version of a registration change carries the binding
//! of each bound graph of the active supergraph, a gateway snapshot rebuilt from the state rows
//! resolves a graph to its upstream and path, a resync publishes them again, and an upstream that a
//! registration is bound to cannot be deleted.

use std::time::{Duration, SystemTime};

use iam_domain::{
    BoundToSubgraph, ChangeStatement, ContentHasher as _, FederationStatement, GatewayPrecondition,
    IamUnitOfWork as _, PolicyState, PolicyView as _, RepositoryError, Republication, ServiceName,
    StateKey, StateRecordCodec as _, SubgraphBinding, SubgraphPath, SubgraphRegistration,
    SupergraphActivation, SupergraphManifest, UpstreamParts, UpstreamStatement, WriteMode,
};
use iam_infrastructure::{JsonStateRecordCodec, PgIamUnitOfWork, Sha256ContentHasher};
use sqlx::PgPool;
use test_support::seed::TestRng;
use test_support::upstream::{upstream, upstream_change};

use crate::state_rows::{assert_head_matches_records, epoch_row, resync_start, with_statements};
use crate::trusted_document_state::{builder, live_entries, rows_of};

/// A supergraph of the graphs `IAM` and `STUB`, as the printer writes its `join__Graph` enum.
const SDL: &str = "enum join__Graph {\n  IAM @join__graph(name: \"iam\", url: \"http://app:8080/graphql\")\n  STUB @join__graph(name: \"stub\", url: \"http://federation-stub:4001/graphql\")\n}\n";

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

async fn commit(pool: &PgPool, rng: &mut TestRng, statements: Vec<ChangeStatement>) -> i64 {
    PgIamUnitOfWork::new(pool.clone())
        .commit(with_statements(rng, statements), WriteMode::Published)
        .await
        .unwrap()
        .policy_version()
        .unwrap()
        .value()
}

fn federation(statement: FederationStatement) -> ChangeStatement {
    ChangeStatement::SaveFederation(Box::new(statement))
}

fn activation() -> ChangeStatement {
    federation(FederationStatement::ActivateSupergraph(
        SupergraphActivation {
            content_hash: Sha256ContentHasher.hash(SDL.as_bytes()),
            sdl: SDL.to_owned(),
            created_at: at(1_700_000_000),
        },
    ))
}

/// The registration of `service`, bound to `upstream` at `path` when one is given.
fn registration(service: &str, bound: Option<(&UpstreamParts, &str)>) -> SubgraphRegistration {
    let binding = bound.map(|(upstream, path)| SubgraphBinding {
        upstream_id: upstream.id,
        path: SubgraphPath::new(path).unwrap(),
    });
    SubgraphRegistration::register(
        ServiceName::new(service).unwrap(),
        &format!("http://{service}:4001/graphql"),
        at(1_700_000_000),
    )
    .unwrap()
    .with_binding(binding, at(1_700_000_001))
}

fn save(registration: SubgraphRegistration) -> ChangeStatement {
    federation(FederationStatement::SaveSubgraph(registration))
}

async fn stored_upstream(
    pool: &PgPool,
    rng: &mut TestRng,
    name: &str,
    service: &str,
) -> UpstreamParts {
    let upstream = upstream(rng, name, service);
    let change = upstream_change(rng, vec![UpstreamStatement::insert(&upstream)]);
    PgIamUnitOfWork::new(pool.clone())
        .commit(change, WriteMode::Published)
        .await
        .unwrap();
    upstream.parts().clone()
}

/// The supergraph manifest that the version `version` wrote, decoded.
async fn manifest_of(pool: &PgPool, version: i64) -> SupergraphManifest {
    let rows = rows_of(pool, version).await;
    let payload = rows
        .iter()
        .find(|(key, _payload)| key == "supergraph/manifest")
        .and_then(|(_key, payload)| payload.clone())
        .expect("a supergraph manifest in the version");
    let PolicyState::SupergraphManifest(manifest) = JsonStateRecordCodec
        .decode(&StateKey::SupergraphManifest, &payload)
        .unwrap()
    else {
        panic!("not a supergraph manifest");
    };
    manifest
}

/// An active supergraph of `IAM` and `STUB` with both registered and unbound.
async fn composed(pool: &PgPool, rng: &mut TestRng) {
    let statements = vec![
        save(registration("iam", None)),
        save(registration("stub", None)),
        activation(),
    ];
    commit(pool, rng, statements).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_registration_change_that_sets_a_binding_publishes_it_in_the_manifest_of_its_version(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let stub = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    composed(&pool, &mut rng).await;

    let version = commit(
        &pool,
        &mut rng,
        vec![save(registration("stub", Some((&stub, "/api/graphql"))))],
    )
    .await;

    let manifest = manifest_of(&pool, version).await;
    let binding = manifest.bindings.get("STUB").unwrap();
    assert_eq!(binding.upstream_id, stub.id);
    assert_eq!(binding.path.as_str(), "/api/graphql");
    assert_eq!(manifest.bindings.get("IAM"), None);
    let rows = rows_of(&pool, version).await;
    assert_eq!(
        rows.iter()
            .filter(|(key, _payload)| key != "__head")
            .count(),
        1,
        "only the manifest changes: {rows:?}"
    );
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_snapshot_rebuilt_from_the_state_rows_resolves_a_bound_graph_and_not_an_unbound_one(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let stub = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    composed(&pool, &mut rng).await;
    commit(
        &pool,
        &mut rng,
        vec![save(registration("stub", Some((&stub, "/graphql"))))],
    )
    .await;
    let (entries, version, log_epoch, digest) = live_entries(&pool).await;
    let (mut builder, cell) = builder();

    builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap();

    let snapshot = cell.current().unwrap();
    let binding = snapshot.subgraph_binding("STUB").unwrap();
    assert_eq!(binding.upstream_id, stub.id);
    assert_eq!(binding.path.as_str(), "/graphql");
    assert_eq!(snapshot.subgraph_binding("IAM"), None);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn unbinding_and_binding_a_service_outside_the_supergraph_publish_no_binding(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let stub = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    let billing = stored_upstream(&pool, &mut rng, "billing-upstream", "billing").await;
    composed(&pool, &mut rng).await;
    commit(
        &pool,
        &mut rng,
        vec![save(registration("stub", Some((&stub, "/graphql"))))],
    )
    .await;

    let unbound = commit(&pool, &mut rng, vec![save(registration("stub", None))]).await;
    let outside = commit(
        &pool,
        &mut rng,
        vec![save(registration("billing", Some((&billing, "/graphql"))))],
    )
    .await;

    assert!(manifest_of(&pool, unbound).await.bindings.is_empty());
    let payload = rows_of(&pool, unbound).await;
    assert!(
        payload
            .iter()
            .all(|(_key, payload)| !payload.as_deref().unwrap_or_default().contains("bindings"))
    );
    assert!(
        rows_of(&pool, outside)
            .await
            .iter()
            .all(|(key, _payload)| key == "__head")
    );
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_resync_publishes_the_bindings_with_the_supergraph_and_keeps_the_head_digest(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let stub = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    composed(&pool, &mut rng).await;
    commit(
        &pool,
        &mut rng,
        vec![save(registration("stub", Some((&stub, "/graphql"))))],
    )
    .await;
    let (log_epoch, version) = epoch_row(&pool).await;
    commit(&pool, &mut rng, vec![resync_start(log_epoch, version)]).await;
    let republish = ChangeStatement::RepublishState(Box::new(Republication::new(
        vec![StateKey::SupergraphManifest],
        Vec::new(),
    )));

    let last = commit(&pool, &mut rng, vec![republish]).await;

    let manifest = manifest_of(&pool, last).await;
    assert_eq!(
        manifest
            .bindings
            .get("STUB")
            .map(|binding| binding.upstream_id),
        Some(stub.id)
    );
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_upstream_that_registrations_are_bound_to_cannot_be_deleted(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let stub = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    let free = stored_upstream(&pool, &mut rng, "free-upstream", "stub").await;
    composed(&pool, &mut rng).await;
    commit(
        &pool,
        &mut rng,
        vec![save(registration("stub", Some((&stub, "/graphql"))))],
    )
    .await;
    let unit = PgIamUnitOfWork::new(pool.clone());

    let refused = unit
        .commit(
            with_statements(
                &mut rng,
                vec![GatewayPrecondition::UpstreamUnbound(stub.id).into()],
            ),
            WriteMode::Published,
        )
        .await;
    let allowed = unit
        .commit(
            with_statements(
                &mut rng,
                vec![GatewayPrecondition::UpstreamUnbound(free.id).into()],
            ),
            WriteMode::Published,
        )
        .await;

    let Err(RepositoryError::BoundToSubgraph(BoundToSubgraph { services })) = refused else {
        panic!("a refusal naming the bound subgraphs: {refused:?}");
    };
    assert_eq!(services, [ServiceName::new("stub").unwrap()]);
    assert!(allowed.is_ok(), "{allowed:?}");
}
