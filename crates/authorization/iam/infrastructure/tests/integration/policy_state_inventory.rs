//! `PgPolicyStateInventory`: every entity that has a state record, listed in a stable order and
//! cut into pages.

use iam_domain::{
    AssignmentScope, ChangeStatement, IamUnitOfWork as _, InventoryEntry,
    PolicyStateInventory as _, RoleKind, ServiceName, StateKey,
};
use iam_infrastructure::{PgIamUnitOfWork, PgPolicyStateInventory};
use sqlx::PgPool;
use test_support::role::{role, role_writer};
use test_support::seed::TestRng;
use test_support::unit_of_work::{iam_change, rebuilt};
use test_support::user_role::{user_role, user_subject};

async fn seeded(pool: &PgPool, rng: &mut TestRng) -> (Vec<StateKey>, StateKey) {
    let unit = PgIamUnitOfWork::new(pool.clone());
    let first = role(rng, "First", RoleKind::Custom);
    let second = role(rng, "Second", RoleKind::Custom);
    let subject = user_subject(rng);
    let assignment = user_role(
        rng,
        first.parts().id,
        subject.clone(),
        AssignmentScope::Global,
    );
    let statements = vec![
        ChangeStatement::SaveRole(Box::new(iam_domain::RoleStatement::insert(
            &first,
            role_writer(rng),
        ))),
        ChangeStatement::SaveRole(Box::new(iam_domain::RoleStatement::insert(
            &second,
            role_writer(rng),
        ))),
        ChangeStatement::SaveUserRole(Box::new(iam_domain::UserRoleStatement::insert(&assignment))),
    ];
    let change = rebuilt(
        &iam_change(rng, iam_domain::DecisionEffect::Affected, 0),
        |parts| parts.statements = statements,
    );
    unit.commit(change, iam_domain::WriteMode::Published)
        .await
        .unwrap();
    let mut roles = vec![
        StateKey::Role(first.parts().id),
        StateKey::Role(second.parts().id),
    ];
    roles.sort();
    (roles, StateKey::Subject(subject))
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_empty_policy_has_no_entries(pool: PgPool) {
    let inventory = PgPolicyStateInventory::new(pool);

    assert_eq!(inventory.count().await.unwrap(), 0);
    assert_eq!(inventory.page(0, 10).await.unwrap().len(), 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn roles_and_subjects_are_listed_in_a_stable_order(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let (roles, subject) = seeded(&pool, &mut rng).await;
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();

    let expected: Vec<InventoryEntry> = roles
        .into_iter()
        .chain([subject])
        .map(InventoryEntry::State)
        .collect();
    assert_eq!(inventory.count().await.unwrap(), 3);
    assert_eq!(all, expected);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn pages_follow_each_other_without_a_gap_or_an_overlap(pool: PgPool) {
    let mut rng = TestRng::from_env();
    seeded(&pool, &mut rng).await;
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();
    let first = inventory.page(0, 2).await.unwrap();
    let rest = inventory.page(2, 2).await.unwrap();
    let beyond = inventory.page(3, 2).await.unwrap();

    assert_eq!([first, rest.clone()].concat(), all);
    assert_eq!(rest.len(), 1);
    assert_eq!(beyond.len(), 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_service_with_active_permissions_is_one_catalogue_entry_after_the_records(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let (roles, subject) = seeded(&pool, &mut rng).await;
    let insert = "INSERT INTO iam_rest_permissions
        (id, permission_key, service, method, path_template, sensitive, audit_always, active,
         created_at)
        VALUES ($1::uuid, $2, 'billing', 'GET', $3, FALSE, FALSE, $4, now())";
    for (id, path, active) in [
        ("0190f2a8-7b3c-7d4e-8f10-0000000000a1", "/invoices", true),
        ("0190f2a8-7b3c-7d4e-8f10-0000000000a2", "/receipts", true),
        ("0190f2a8-7b3c-7d4e-8f10-0000000000a3", "/archive", false),
    ] {
        sqlx::query(insert)
            .bind(id)
            .bind(format!("rest:billing:GET {path}"))
            .bind(path)
            .bind(active)
            .execute(&pool)
            .await
            .unwrap();
    }
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();

    let mut expected: Vec<InventoryEntry> = roles
        .into_iter()
        .chain([subject])
        .map(InventoryEntry::State)
        .collect();
    expected.push(InventoryEntry::Catalogue(
        ServiceName::new("billing").unwrap(),
    ));
    assert_eq!(inventory.count().await.unwrap(), 4);
    assert_eq!(all, expected);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_global_cut_off_is_listed_before_the_policy_and_the_other_revocations_after_it(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let (roles, subject) = seeded(&pool, &mut rng).await;
    let user = "0190f2a8-7b3c-7d4e-8f10-0000000000b1";
    for statement in [
        "INSERT INTO iam_global_token_cutoff (id, tokens_valid_after, set_by, set_at)
        VALUES (1, now(), 'user:' || $1, now())",
        "INSERT INTO iam_user_token_validity
            (user_id, tokens_valid_after, source, updated_at, prune_after)
        VALUES ($1::uuid, now(), 'operator', now(), now())",
        "INSERT INTO iam_revoked_sessions
            (session_id, id, user_id, source, revoked_by, revoked_at, prune_after)
        VALUES ('session-1', gen_random_uuid(), $1::uuid, 'operator', 'user:' || $1, now(), now())",
    ] {
        sqlx::query(statement)
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();
    }
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();

    let key = |text: &str| StateKey::parse(text).unwrap();
    let expected: Vec<InventoryEntry> = [key("revocation/global")]
        .into_iter()
        .chain(roles)
        .chain([
            subject,
            key("revocation/session/session-1"),
            key(&format!("revocation/user/{user}")),
        ])
        .map(InventoryEntry::State)
        .collect();
    assert_eq!(inventory.count().await.unwrap(), 6);
    assert_eq!(all, expected);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_service_with_only_an_active_openapi_document_is_a_catalogue_entry(pool: PgPool) {
    for (service, status) in [("core", "active"), ("drafts", "draft"), ("old", "retired")] {
        sqlx::query(
            "INSERT INTO iam_openapi_specs (id, service, content_hash, document, status,
                uploaded_by, created_at)
            VALUES (gen_random_uuid(), $1, sha256(convert_to('{}', 'UTF8')), '{}', $2,
                'system:test', now())",
        )
        .bind(service)
        .bind(status)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO iam_openapi_published (service, published_state) VALUES ('gone', '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();

    let expected: Vec<InventoryEntry> = ["core", "gone"]
        .into_iter()
        .map(|name| InventoryEntry::Catalogue(ServiceName::new(name).unwrap()))
        .collect();
    assert_eq!(inventory.count().await.unwrap(), 2);
    assert_eq!(all, expected);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn every_trusted_document_is_one_entry_in_hash_order(pool: PgPool) {
    use iam_domain::ContentHasher as _;

    let documents = ["{ a }", "{ b }"];
    for document in documents {
        sqlx::query(
            "INSERT INTO iam_trusted_documents (hash, client_name, document, created_by,
                created_at)
            VALUES (encode(sha256(convert_to($1, 'UTF8')), 'hex'), 'web', $1, 'system:test',
                now())",
        )
        .bind(document)
        .execute(&pool)
        .await
        .unwrap();
    }
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();

    let mut expected: Vec<InventoryEntry> = documents
        .into_iter()
        .map(|document| {
            let hash = iam_infrastructure::Sha256ContentHasher.hash(document.as_bytes());
            InventoryEntry::State(StateKey::TrustedDocument(hash.into()))
        })
        .collect();
    expected.sort();
    assert_eq!(inventory.count().await.unwrap(), 2);
    assert_eq!(all, expected);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_active_supergraph_is_one_entry_and_an_inactive_one_none(pool: PgPool) {
    for (sdl, active) in [
        ("schema { query: Query }", false),
        ("type Query { a: Int }", true),
    ] {
        sqlx::query(
            "INSERT INTO iam_supergraphs (content_hash, sdl, policy_version, created_at, active)
            VALUES (sha256(convert_to($1, 'UTF8')), $1, 1, now(), $2)",
        )
        .bind(sdl)
        .bind(active)
        .execute(&pool)
        .await
        .unwrap();
    }
    let inventory = PgPolicyStateInventory::new(pool);

    let all = inventory.page(0, 100).await.unwrap();

    assert_eq!(inventory.count().await.unwrap(), 1);
    assert_eq!(all, [InventoryEntry::State(StateKey::SupergraphManifest)]);
}
