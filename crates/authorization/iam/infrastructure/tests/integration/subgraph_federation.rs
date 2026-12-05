//! The subgraph registrations and the active supergraph (ADR 0034): the `iam_subgraphs` and
//! `iam_supergraphs` tables, their repositories and the statements of the unit of work that write
//! them.

use std::time::{Duration, SystemTime};

use iam_domain::{
    ChangeStatement, ContentHash, DecisionEffect, EntityVersion, FederationStatement,
    GatewayPrecondition, IamChange, IamUnitOfWork as _, PolicyVersion, RepositoryError, RoutingUrl,
    ServiceName, SubgraphBinding, SubgraphPath, SubgraphRegistration,
    SubgraphRegistrationRepository as _, SupergraphActivation, SupergraphRepository as _, Upstream,
    UpstreamId, UpstreamParts, UpstreamStatement, WriteMode,
};
use iam_infrastructure::{
    PgIamUnitOfWork, PgSubgraphRegistrationRepository, PgSupergraphRepository,
};
use sqlx::PgPool;
use test_support::seed::TestRng;
use test_support::unit_of_work::{iam_change, rebuilt};
use test_support::upstream::{upstream, upstream_change};

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

/// A change that affects decisions and runs `statements`.
fn change_with(rng: &mut TestRng, statements: Vec<ChangeStatement>) -> IamChange {
    rebuilt(&iam_change(rng, DecisionEffect::Affected, 1), |parts| {
        parts.statements = statements;
    })
}

async fn commit(pool: &PgPool, change: IamChange) -> Result<Option<i64>, RepositoryError> {
    PgIamUnitOfWork::new(pool.clone())
        .commit(change, WriteMode::Published)
        .await
        .map(|receipt| receipt.policy_version().map(PolicyVersion::value))
}

fn save(registration: SubgraphRegistration) -> ChangeStatement {
    ChangeStatement::SaveFederation(Box::new(FederationStatement::SaveSubgraph(registration)))
}

/// The SHA-256 hash of the SDL, computed by PostgreSQL as the table checks it.
async fn hash_of(pool: &PgPool, sdl: &str) -> ContentHash {
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT sha256(convert_to($1, 'UTF8'))")
        .bind(sdl)
        .fetch_one(pool)
        .await
        .unwrap();
    ContentHash::new(&bytes).unwrap()
}

async fn activation(pool: &PgPool, sdl: &str, created: u64) -> ChangeStatement {
    ChangeStatement::SaveFederation(Box::new(FederationStatement::ActivateSupergraph(
        SupergraphActivation {
            content_hash: hash_of(pool, sdl).await,
            sdl: sdl.to_owned(),
            created_at: at(created),
        },
    )))
}

/// Every stored supergraph as `(sdl, policy_version, active)`, oldest first.
async fn supergraph_rows(pool: &PgPool) -> Vec<(String, i64, bool)> {
    sqlx::query_as("SELECT sdl, policy_version, active FROM iam_supergraphs ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_saved_registration_is_read_back_with_its_routing_url_and_times(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let registration = SubgraphRegistration::register(
        service("stub"),
        "http://federation-stub:4001/graphql",
        at(1_700_000_000),
    )
    .unwrap();

    commit(
        &pool,
        change_with(&mut rng, vec![save(registration.clone())]),
    )
    .await
    .unwrap();

    let repository = PgSubgraphRegistrationRepository::new(pool.clone());
    assert_eq!(
        repository.find(&service("stub")).await.unwrap(),
        Some(registration.clone())
    );
    assert_eq!(repository.find(&service("billing")).await.unwrap(), None);
    assert_eq!(repository.find_all().await.unwrap(), vec![registration]);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_second_save_for_the_same_service_replaces_the_routing_url(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let first = SubgraphRegistration::register(
        service("stub"),
        "http://federation-stub:4001/graphql",
        at(1_700_000_000),
    )
    .unwrap();
    let billing = SubgraphRegistration::register(
        service("billing"),
        "https://billing.example.com/graphql",
        at(1_700_000_050),
    )
    .unwrap();
    commit(
        &pool,
        change_with(&mut rng, vec![save(first.clone()), save(billing.clone())]),
    )
    .await
    .unwrap();
    // A save that carries another time of registration still keeps the stored one.
    let second = SubgraphRegistration::register(
        service("stub"),
        "https://stub.example.com/graphql",
        at(1_700_000_100),
    )
    .unwrap();

    commit(&pool, change_with(&mut rng, vec![save(second)]))
        .await
        .unwrap();

    let expected = first.with_routing_url(
        RoutingUrl::new("https://stub.example.com/graphql").unwrap(),
        at(1_700_000_100),
    );
    let repository = PgSubgraphRegistrationRepository::new(pool.clone());
    assert_eq!(
        repository.find(&service("stub")).await.unwrap(),
        Some(expected.clone())
    );
    assert_eq!(
        repository.find_all().await.unwrap(),
        vec![billing, expected]
    );
}

fn remove(name: &str) -> ChangeStatement {
    ChangeStatement::SaveFederation(Box::new(FederationStatement::RemoveSubgraph(service(name))))
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_removed_registration_is_gone_and_the_others_stay(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let stub = SubgraphRegistration::register(
        service("stub"),
        "http://federation-stub:4001/graphql",
        at(1_700_000_000),
    )
    .unwrap();
    let billing = SubgraphRegistration::register(
        service("billing"),
        "https://billing.example.com/graphql",
        at(1_700_000_050),
    )
    .unwrap();
    commit(
        &pool,
        change_with(&mut rng, vec![save(stub), save(billing.clone())]),
    )
    .await
    .unwrap();

    commit(&pool, change_with(&mut rng, vec![remove("stub")]))
        .await
        .unwrap();

    let repository = PgSubgraphRegistrationRepository::new(pool.clone());
    assert_eq!(repository.find(&service("stub")).await.unwrap(), None);
    assert_eq!(repository.find_all().await.unwrap(), vec![billing]);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn removing_a_service_without_a_registration_is_not_found_and_rolls_the_change_back(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let billing = SubgraphRegistration::register(
        service("billing"),
        "https://billing.example.com/graphql",
        at(1_700_000_050),
    )
    .unwrap();

    let outcome = commit(
        &pool,
        change_with(&mut rng, vec![save(billing), remove("stub")]),
    )
    .await;

    assert!(
        matches!(outcome, Err(RepositoryError::NotFound)),
        "{outcome:?}"
    );
    let repository = PgSubgraphRegistrationRepository::new(pool.clone());
    assert_eq!(repository.find_all().await.unwrap(), []);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_table_refuses_a_routing_url_with_user_info_or_a_fragment(pool: PgPool) {
    for routing_url in [
        "http://user@stub/graphql",
        "http://stub/graphql#top",
        "ftp://stub",
    ] {
        let error = sqlx::query(
            "INSERT INTO iam_subgraphs (service, routing_url, created_at, updated_at) \
             VALUES ('stub', $1, now(), now())",
        )
        .bind(routing_url)
        .execute(&pool)
        .await
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("iam_subgraphs_routing_url_check")
        );
    }
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_committed_supergraph_is_the_only_active_one_with_its_hash_sdl_and_policy_version(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let repository = PgSupergraphRepository::new(pool.clone());
    assert_eq!(repository.find_active().await.unwrap(), None);
    let first = activation(&pool, "schema { query: Query } # first", 10).await;
    commit(&pool, change_with(&mut rng, vec![first]))
        .await
        .unwrap();
    let second = activation(&pool, "schema { query: Query } # second", 20).await;

    let version = commit(&pool, change_with(&mut rng, vec![second]))
        .await
        .unwrap();

    assert_eq!(version, Some(2));
    let active = repository.find_active().await.unwrap().unwrap();
    assert_eq!(
        active.content_hash,
        hash_of(&pool, "schema { query: Query } # second").await
    );
    assert_eq!(active.sdl, "schema { query: Query } # second");
    assert_eq!(active.policy_version, PolicyVersion::new(2).unwrap());
    assert_eq!(active.created_at, at(20));
    assert_eq!(
        supergraph_rows(&pool).await,
        [
            ("schema { query: Query } # first".to_owned(), 1, false),
            ("schema { query: Query } # second".to_owned(), 2, true),
        ]
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_supergraph_composed_again_is_activated_again_under_the_new_policy_version(pool: PgPool) {
    let mut rng = TestRng::from_env();
    for (sdl, created) in [("type Query { a: Int }", 10), ("type Query { b: Int }", 20)] {
        let statement = activation(&pool, sdl, created).await;
        commit(&pool, change_with(&mut rng, vec![statement]))
            .await
            .unwrap();
    }
    let again = activation(&pool, "type Query { a: Int }", 30).await;

    commit(&pool, change_with(&mut rng, vec![again]))
        .await
        .unwrap();

    let active = PgSupergraphRepository::new(pool.clone())
        .find_active()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            active.sdl.as_str(),
            active.policy_version.value(),
            active.created_at
        ),
        ("type Query { a: Int }", 3, at(10))
    );
    assert_eq!(
        supergraph_rows(&pool).await,
        [
            ("type Query { a: Int }".to_owned(), 3, true),
            ("type Query { b: Int }".to_owned(), 2, false),
        ]
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_change_that_rolls_back_leaves_the_previous_active_supergraph_unchanged(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let first = activation(&pool, "type Query { a: Int }", 10).await;
    let stored = change_with(&mut rng, vec![first]);
    commit(&pool, stored.clone()).await.unwrap();
    let repository = PgSupergraphRepository::new(pool.clone());
    let before = repository.find_active().await.unwrap();
    // The supergraph write runs, then the receipt of the reused change id refuses the change.
    let second = activation(&pool, "type Query { b: Int }", 20).await;
    let refused = rebuilt(&change_with(&mut rng, vec![second]), |parts| {
        parts.change_id = stored.parts().change_id;
    });

    let outcome = commit(&pool, refused).await;

    assert!(matches!(outcome, Err(RepositoryError::AlreadyExists)));
    assert_eq!(repository.find_active().await.unwrap(), before);
    assert_eq!(
        supergraph_rows(&pool).await,
        [("type Query { a: Int }".to_owned(), 1, true)]
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_supergraph_whose_hash_is_not_the_hash_of_its_sdl_is_refused(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let statement = ChangeStatement::SaveFederation(Box::new(
        FederationStatement::ActivateSupergraph(SupergraphActivation {
            content_hash: ContentHash::new(&[0x44; 32]).unwrap(),
            sdl: "type Query { a: Int }".to_owned(),
            created_at: at(10),
        }),
    ));

    let outcome = commit(&pool, change_with(&mut rng, vec![statement])).await;

    assert!(matches!(outcome, Err(RepositoryError::Unavailable(_))));
    assert_eq!(supergraph_rows(&pool).await, []);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_table_refuses_a_second_active_supergraph(pool: PgPool) {
    let insert = "INSERT INTO iam_supergraphs (content_hash, sdl, policy_version, created_at, \
                  active) VALUES (sha256(convert_to($1, 'UTF8')), $1, 1, now(), true)";
    sqlx::query(insert)
        .bind("type Query { a: Int }")
        .execute(&pool)
        .await
        .unwrap();

    let error = sqlx::query(insert)
        .bind("type Query { b: Int }")
        .execute(&pool)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("iam_supergraphs_active_key"));
}

/// Stores the upstream `name` that serves `catalog_service` and answers its identifier.
async fn stored_upstream(
    pool: &PgPool,
    rng: &mut TestRng,
    name: &str,
    catalog_service: &str,
) -> UpstreamParts {
    let upstream = upstream(rng, name, catalog_service);
    let change = upstream_change(rng, vec![UpstreamStatement::insert(&upstream)]);
    commit(pool, change).await.unwrap();
    upstream.parts().clone()
}

fn binding(upstream_id: UpstreamId, path: &str) -> SubgraphBinding {
    SubgraphBinding {
        upstream_id,
        path: SubgraphPath::new(path).unwrap(),
    }
}

fn stub_registration() -> SubgraphRegistration {
    SubgraphRegistration::register(
        service("stub"),
        "http://federation-stub:4001/graphql",
        at(1_700_000_000),
    )
    .unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_bound_registration_is_read_back_with_its_binding_and_a_later_save_unbinds_it(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let stub_upstream = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    let bound = stub_registration().with_binding(
        Some(binding(stub_upstream.id, "/api/graphql")),
        at(1_700_000_010),
    );
    commit(&pool, change_with(&mut rng, vec![save(bound.clone())]))
        .await
        .unwrap();
    let repository = PgSubgraphRegistrationRepository::new(pool.clone());
    assert_eq!(
        repository.find(&service("stub")).await.unwrap(),
        Some(bound.clone())
    );

    let unbound = bound.with_binding(None, at(1_700_000_020));
    commit(&pool, change_with(&mut rng, vec![save(unbound.clone())]))
        .await
        .unwrap();

    assert_eq!(repository.find_all().await.unwrap(), vec![unbound]);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_binding_to_a_deleted_upstream_or_one_of_another_service_is_a_conflict(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let stub_upstream = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    let billing = stored_upstream(&pool, &mut rng, "billing", "billing").await;
    let deleted = Upstream::restore(UpstreamParts {
        version: stub_upstream.version.next().unwrap(),
        deleted_at: Some(at(1_700_000_005)),
        updated_at: at(1_700_000_005),
        ..stub_upstream.clone()
    });
    let deletion = upstream_change(
        &mut rng,
        vec![UpstreamStatement::update(&deleted, EntityVersion::INITIAL)],
    );
    commit(&pool, deletion).await.unwrap();

    for upstream_id in [stub_upstream.id, billing.id] {
        let guard = GatewayPrecondition::RouteTargets {
            upstream_id,
            service: service("stub"),
            rate_policies: Vec::new(),
        };
        let bound = stub_registration()
            .with_binding(Some(binding(upstream_id, "/graphql")), at(1_700_000_010));
        let outcome = commit(
            &pool,
            change_with(&mut rng, vec![guard.into(), save(bound)]),
        )
        .await;

        assert!(
            matches!(outcome, Err(RepositoryError::Conflict)),
            "{outcome:?}"
        );
    }
    let repository = PgSubgraphRegistrationRepository::new(pool.clone());
    assert_eq!(repository.find_all().await.unwrap(), []);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_table_refuses_half_a_binding_a_relative_path_and_an_unknown_upstream(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let stub_upstream = stored_upstream(&pool, &mut rng, "stub-upstream", "stub").await;
    let known = stub_upstream.id.as_uuid().to_string();
    let unknown = "0190f2a8-7b3c-7d4e-8f10-1234567890ff".to_owned();
    let refused = [
        (Some(known.clone()), None, "iam_subgraphs_binding_check"),
        (None, Some("/graphql"), "iam_subgraphs_binding_check"),
        (
            Some(known.clone()),
            Some("graphql"),
            "iam_subgraphs_path_check",
        ),
        (
            Some(known.clone()),
            Some("/graphql?a=1"),
            "iam_subgraphs_path_check",
        ),
        (Some(known), Some("/graph ql"), "iam_subgraphs_path_check"),
        (
            Some(unknown),
            Some("/graphql"),
            "iam_subgraphs_upstream_id_fkey",
        ),
    ];

    for (upstream_id, path, constraint) in refused {
        let error = sqlx::query(
            "INSERT INTO iam_subgraphs (service, routing_url, upstream_id, path, created_at, \
             updated_at) VALUES ('stub', 'http://stub/graphql', $1::uuid, $2, now(), now())",
        )
        .bind(upstream_id)
        .bind(path)
        .execute(&pool)
        .await
        .unwrap_err();

        assert!(error.to_string().contains(constraint), "{error}");
    }
}
