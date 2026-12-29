//! `service migrate` and `service migrate revert` against a database of its own.

use std::fs::File;
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};
use tokio::time::Instant;

use crate::support::{
    DEAD_DATABASE_URL, Scratch, database_url, entries, problems, said, silent_listener, stderr,
    stdout,
};

const TABLE_EXISTS: &str = "SELECT to_regclass('example_api_resources') IS NOT NULL";
/// The embedded migrations, oldest first: the version and what the migration creates, a table
/// (`table`) or a column of an existing table (`table.column`).
const MIGRATIONS: [(&str, &str); 31] = [
    ("20261110000000", "example_api_resources"),
    ("20261122000224", "iam_policy_epoch"),
    ("20261122125604", "iam_security_audit_events"),
    ("20261122134428", "iam_outbox"),
    ("20261122134436", "iam_idempotency_keys"),
    ("20261122134442", "iam_change_receipts"),
    ("20261122171627", "iam_revoked_sessions"),
    ("20261122192547", "iam_roles"),
    ("20261122205127", "iam_user_roles"),
    ("20261122213957", "iam_graphql_specs"),
    ("20261122222859", "iam_openapi_specs"),
    ("20261123022344", "iam_change_receipts.revoked_assignments"),
    ("20261123111053", "iam_task_state"),
    ("20261123163401", "iam_route_rate_policies"),
    ("20261123201326", "iam_change_receipts.propagation_status"),
    ("20261124014501", "iam_bulk_operations"),
    ("20261124045238", "iam_bulk_role_targets"),
    ("20261124113431", "iam_token_lifetime_floor"),
    ("20261125052521", "iam_roles.published_state"),
    (
        "20261128155505",
        "iam_change_receipts.propagation_pods_acknowledged",
    ),
    (
        "20261128180930",
        "iam_bulk_operations.propagation_pods_acknowledged",
    ),
    ("20261129144654", "iam_catalogue_published"),
    ("20261201001018", "iam_outbox_published_at_idx"),
    ("20261201003021", "iam_relay_epoch"),
    ("20261203230433", "iam_openapi_published"),
    ("20261204002849", "iam_routes.federated"),
    ("20261205120608", "iam_subgraphs"),
    ("20261205120609", "iam_supergraphs"),
    ("20261205131325", "iam_trusted_documents"),
    ("20261205172246", "iam_routes.trusted_documents_only"),
    ("20261205190048", "iam_subgraphs.upstream_id"),
];
/// One line per object the migrations own in the current schema: relations, columns, indexes,
/// constraints, triggers, functions and types. The bookkeeping table of the migrator is left out.
const SCHEMA_SNAPSHOT: &str = "\
    SELECT line FROM ( \
      SELECT 'relation ' || c.relkind::text || ' ' || c.relname AS line \
        FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
        WHERE n.nspname = current_schema() AND c.relname <> '_sqlx_migrations' \
          AND c.relname NOT LIKE '\\_sqlx\\_migrations%' \
      UNION ALL \
      SELECT 'column ' || table_name || '.' || column_name || ' ' || data_type || ' ' \
          || is_nullable || ' ' || COALESCE(column_default, '') \
        FROM information_schema.columns \
        WHERE table_schema = current_schema() AND table_name <> '_sqlx_migrations' \
      UNION ALL \
      SELECT 'index ' || indexdef FROM pg_indexes \
        WHERE schemaname = current_schema() AND tablename <> '_sqlx_migrations' \
      UNION ALL \
      SELECT 'constraint ' || conrelid::regclass::text || ' ' || conname || ' ' \
          || pg_get_constraintdef(oid) \
        FROM pg_constraint \
        WHERE connamespace = current_schema()::regnamespace \
          AND conrelid::regclass::text <> '_sqlx_migrations' \
      UNION ALL \
      SELECT 'trigger ' || tgrelid::regclass::text || ' ' || tgname FROM pg_trigger \
        WHERE NOT tgisinternal AND tgrelid::regclass::text <> '_sqlx_migrations' \
      UNION ALL \
      SELECT 'function ' || p.oid::regprocedure::text FROM pg_proc p \
        WHERE p.pronamespace = current_schema()::regnamespace \
      UNION ALL \
      SELECT 'type ' || t.typname FROM pg_type t \
        WHERE t.typnamespace = current_schema()::regnamespace AND t.typtype IN ('e', 'd') \
    ) objects ORDER BY line";
/// What a process start and the output handling may add to a wait that is bounded by its timeout.
const MARGIN: Duration = Duration::from_millis(700);

async fn exists(pool: &PgPool, sql: &'static str) -> bool {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn table_exists(pool: &PgPool) -> bool {
    exists(pool, TABLE_EXISTS).await
}

/// Whether the table or column of each migration exists, oldest migration first.
async fn tables(pool: &PgPool) -> Vec<bool> {
    let mut present = Vec::new();
    for (_version, object) in MIGRATIONS {
        let exists: bool = match object.split_once('.') {
            Some((table, column)) => sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2)",
            )
            .bind(table)
            .bind(column)
            .fetch_one(pool)
            .await
            .unwrap(),
            None => sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(object)
                .fetch_one(pool)
                .await
                .unwrap(),
        };
        present.push(exists);
    }
    present
}

/// The expected presence of the tables when the oldest `applied` migrations are applied.
fn applied(applied: usize) -> Vec<bool> {
    (0..MIGRATIONS.len()).map(|index| index < applied).collect()
}

/// What `service migrate` logs when it applies every embedded migration.
fn all_applied() -> String {
    format!("applied the pending migrations: {}", MIGRATIONS.len())
}

/// The message of the one entry of a migration that succeeded, with its number.
fn done(output: &Output) -> String {
    let entries = entries(output);
    assert_eq!(stdout(output), "");
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["level"], "INFO");
    let message = entries[0]["message"].as_str().unwrap();
    ["count", "version"]
        .iter()
        .filter_map(|name| entries[0][name].as_i64())
        .fold(message.to_owned(), |text, value| format!("{text}: {value}"))
}

/// Checks that `lines` are one entry per failed attempt and then the failure of the command.
fn assert_waited_then_failed(lines: &[Value], attempts: usize, kind: &str) {
    assert_eq!(lines.len(), attempts.saturating_add(1), "{lines:?}");
    for (line, number) in lines.iter().zip(1..=attempts) {
        assert_eq!(line["message"], "waiting for database", "{line}");
        assert_eq!(line["operation"], "database.connect", "{line}");
        assert_eq!(line["dependency"], "database", "{line}");
        assert_eq!(line["error.kind"], kind, "{line}");
        assert_eq!(line["attempt"], number, "{line}");
        assert!(line["duration_ms"].is_u64(), "{line}");
    }
    let last = &lines[attempts];
    assert_eq!(last["message"], "command failed", "{last}");
    assert_eq!(last["operation"], "database.migrate", "{last}");
    assert_eq!(last["error.kind"], kind, "{last}");
}

#[sqlx::test(migrations = false)]
async fn migrate_applies_once_and_changes_nothing_the_second_time(pool: PgPool) {
    let url = database_url(&pool).await;
    let scratch = Scratch::new();

    let first = scratch.run(&["migrate"], &[("DATABASE_URL", &url)]);
    let tables_after_first = tables(&pool).await;
    let second = scratch.run(&["migrate"], &[("DATABASE_URL", &url)]);

    assert!(first.status.success());
    assert_eq!(done(&first), all_applied());
    assert_eq!(tables_after_first, applied(MIGRATIONS.len()));
    assert!(second.status.success());
    assert_eq!(done(&second), "applied the pending migrations: 0");
    assert_eq!(tables(&pool).await, applied(MIGRATIONS.len()));
}

#[sqlx::test(migrations = false)]
async fn revert_removes_the_newest_table_first_and_migrate_creates_all_again(pool: PgPool) {
    let url = database_url(&pool).await;
    let scratch = Scratch::new();
    let variables = [("DATABASE_URL", url.as_str())];
    assert!(scratch.run(&["migrate"], &variables).status.success());

    for (remaining, (version, _object)) in MIGRATIONS.iter().enumerate().rev() {
        let reverted = scratch.run(&["migrate", "revert"], &variables);

        assert!(reverted.status.success(), "{version}");
        assert_eq!(
            done(&reverted),
            format!("reverted the migration: {version}")
        );
        assert_eq!(tables(&pool).await, applied(remaining), "{version}");
    }
    let nothing = scratch.run(&["migrate", "revert"], &variables);
    let again = scratch.run(&["migrate"], &variables);

    assert!(nothing.status.success());
    assert_eq!(done(&nothing), "nothing to revert");
    assert!(again.status.success());
    assert_eq!(done(&again), all_applied());
    assert_eq!(tables(&pool).await, applied(MIGRATIONS.len()));
}

/// The rights of `role` on the relation, in the order select, insert, update, delete, truncate.
async fn rights(pool: &PgPool, role: &str, relation: &str) -> Vec<bool> {
    sqlx::query_scalar(
        "SELECT has_table_privilege($1, $2, right_name) FROM \
         unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE', 'TRUNCATE']) \
         WITH ORDINALITY AS wanted (right_name, place) ORDER BY place",
    )
    .bind(role)
    .bind(relation)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Roles belong to the whole server, so each test takes a name of its own and drops it.
#[sqlx::test(migrations = false)]
async fn migrate_gives_the_runtime_role_its_rights_and_takes_back_all_others(pool: PgPool) {
    let url = database_url(&pool).await;
    let scratch = Scratch::new();
    let role = "Migrate runtime-role";
    let statement = |sql: String| sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool);
    statement(format!(
        r#"DROP ROLE IF EXISTS "{role}"; CREATE ROLE "{role}""#
    ))
    .await
    .unwrap();
    let plain = scratch.run(&["migrate"], &[("DATABASE_URL", &url)]);
    let before = rights(&pool, role, "iam_roles").await;
    statement(format!(
        r#"GRANT ALL ON iam_security_audit_events TO "{role}""#
    ))
    .await
    .unwrap();
    let variables = [
        ("DATABASE_URL", url.as_str()),
        ("DATABASE_RUNTIME_ROLE", role),
    ];

    let runs = [(); 2].map(|()| scratch.run(&["migrate"], &variables));

    assert!(plain.status.success());
    assert_eq!(before, [false; 5]);
    for run in &runs {
        assert!(run.status.success(), "{}", stderr(run));
        assert_eq!(done(run), "applied the pending migrations: 0");
    }
    for (relation, expected) in [
        ("iam_roles", [true, true, true, true, false]),
        (
            "iam_security_audit_events",
            [true, true, false, false, false],
        ),
        (
            "iam_security_audit_chain_head",
            [true, false, true, false, false],
        ),
        ("_sqlx_migrations", [true, false, false, false, false]),
    ] {
        assert_eq!(rights(&pool, role, relation).await, expected, "{relation}");
    }
    let sequences: Vec<bool> = sqlx::query_scalar(
        "SELECT has_sequence_privilege($1, oid, 'USAGE') FROM pg_class \
         WHERE relkind = 'S' AND relnamespace = current_schema()::regnamespace",
    )
    .bind(role)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!sequences.is_empty() && sequences.iter().all(|usage| *usage));
    statement(format!(r#"DROP OWNED BY "{role}"; DROP ROLE "{role}""#))
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
async fn migrate_refuses_a_runtime_role_that_owns_the_tables_or_does_not_exist(pool: PgPool) {
    let url = database_url(&pool).await;
    let owner: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .unwrap();

    for (role, reason) in [
        (owner.as_str(), "owns the tables"),
        ("nobody-of-migrate", "does not exist"),
    ] {
        let output = Scratch::new().run(
            &["migrate"],
            &[("DATABASE_URL", &url), ("DATABASE_RUNTIME_ROLE", role)],
        );

        let log = said(&output);
        assert_eq!(output.status.code(), Some(1), "{log}");
        assert!(
            log.starts_with("command failed: ") && log.contains(reason),
            "{log}"
        );
        assert_eq!(rights(&pool, &owner, "iam_roles").await, [true; 5]);
    }
}

/// Every object the migrations own in the current schema, sorted.
async fn schema_snapshot(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(SCHEMA_SNAPSHOT)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Reverts the newest migration, which must be `version`, and returns the schema that is left.
async fn revert_one(
    pool: &PgPool,
    scratch: &Scratch,
    variables: &[(&str, &str)],
    version: &str,
) -> Vec<String> {
    let reverted = scratch.run(&["migrate", "revert"], variables);
    assert!(
        reverted.status.success(),
        "{version}: {}",
        stderr(&reverted)
    );
    assert_eq!(
        done(&reverted),
        format!("reverted the migration: {version}")
    );
    schema_snapshot(pool).await
}

/// Applies the migrations up to and including `version`, and no further.
async fn apply_up_to(pool: &PgPool, version: &str) {
    shared_infrastructure::persistence::MIGRATOR
        .run_to(version.parse().unwrap(), pool)
        .await
        .unwrap();
}

/// Each migration round-trips on its own: the schema of every step is recorded going down
/// (`service migrate revert`, which must name the version it reverted), then each migration is
/// applied alone on top of the one before it, which must rebuild exactly the schema that was
/// recorded, and is reverted and applied once more, so a down that misses an object of its up
/// ("column already exists" on the next up) or an up that does not rebuild it is caught at its
/// own step, not hidden behind the `DROP TABLE` of an earlier migration.
#[sqlx::test(migrations = false)]
async fn every_migration_round_trips_alone_through_its_up_and_its_down(pool: PgPool) {
    let url = database_url(&pool).await;
    let scratch = Scratch::new();
    let variables = [("DATABASE_URL", url.as_str())];
    assert!(scratch.run(&["migrate"], &variables).status.success());
    let mut descending = vec![schema_snapshot(&pool).await];
    for (version, _object) in MIGRATIONS.iter().rev() {
        let after = revert_one(&pool, &scratch, &variables, version).await;
        assert_ne!(
            descending.last(),
            Some(&after),
            "{version}: the revert removed nothing"
        );
        descending.push(after);
    }
    let ascending: Vec<&Vec<String>> = descending.iter().rev().collect();
    assert_eq!(
        ascending.first().copied(),
        Some(&Vec::<String>::new()),
        "objects left after every revert"
    );

    for (index, (version, _object)) in MIGRATIONS.iter().enumerate() {
        let below = ascending.get(index).copied().unwrap();
        let above = ascending.get(index.saturating_add(1)).copied().unwrap();
        apply_up_to(&pool, version).await;
        assert_eq!(
            &schema_snapshot(&pool).await,
            above,
            "{version}: its up did not rebuild what its down removed"
        );
        let reverted = revert_one(&pool, &scratch, &variables, version).await;
        assert_eq!(&reverted, below, "{version}: its down left another schema");
        apply_up_to(&pool, version).await;
        assert_eq!(
            &schema_snapshot(&pool).await,
            above,
            "{version}: the second up built another schema"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn revert_on_a_database_that_was_never_migrated_has_nothing_to_revert(pool: PgPool) {
    let url = database_url(&pool).await;

    let output = Scratch::new().run(&["migrate", "revert"], &[("DATABASE_URL", &url)]);

    assert!(output.status.success());
    assert_eq!(done(&output), "nothing to revert");
    assert!(!table_exists(&pool).await);
}

#[test]
fn an_unreachable_database_is_retried_once_per_second_and_then_fails() {
    let scratch = Scratch::new();
    let started = Instant::now();

    let output = scratch.run(
        &["migrate"],
        &[
            ("DATABASE_URL", DEAD_DATABASE_URL),
            ("DATABASE_WAIT_TIMEOUT", "2s"),
        ],
    );

    let elapsed = started.elapsed();
    let lines = entries(&output);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert_waited_then_failed(&lines, 2, "connection_refused");
    assert!(
        !stderr(&output).contains("unused"),
        "the password is not printed: {lines:?}"
    );
    assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(2) + MARGIN, "{elapsed:?}");
}

/// A database that answers and refuses the login will refuse it again, so the command says so at
/// once instead of hiding it behind the wait.
#[sqlx::test(migrations = false)]
async fn a_refused_login_ends_the_wait_at_once(pool: PgPool) {
    let url = database_url(&pool).await;
    let (scheme, rest) = url.split_once("://").unwrap();
    let (_login, address) = rest.rsplit_once('@').unwrap();
    let wrong = format!("{scheme}://nobody:wrong@{address}");
    let started = Instant::now();

    let output = Scratch::new().run(
        &["migrate"],
        &[("DATABASE_URL", &wrong), ("DATABASE_WAIT_TIMEOUT", "30s")],
    );

    let lines = entries(&output);
    assert_eq!(output.status.code(), Some(1), "{lines:?}");
    assert_waited_then_failed(&lines, 1, "authentication");
    assert!(started.elapsed() < Duration::from_secs(10), "{lines:?}");
}

#[test]
fn a_wait_shorter_than_a_second_still_makes_one_attempt() {
    let output = Scratch::new().run(
        &["migrate", "revert"],
        &[
            ("DATABASE_URL", DEAD_DATABASE_URL),
            ("DATABASE_WAIT_TIMEOUT", "100ms"),
        ],
    );

    assert_eq!(output.status.code(), Some(1));
    assert_waited_then_failed(&entries(&output), 1, "connection_refused");
}

#[test]
fn a_database_that_accepts_but_never_answers_is_a_failed_attempt_after_the_acquire_timeout() {
    let (log, status, _elapsed) = migrate_against_a_silent_database("1s", "300ms");

    assert_eq!(status, Some(1));
    assert_waited_then_failed(&log, 1, "timeout");
}

/// Runs `service migrate` against a listener that never answers, and returns the log, the status
/// and the time the whole command took.
fn migrate_against_a_silent_database(
    wait: &str,
    acquire: &str,
) -> (Vec<Value>, Option<i32>, Duration) {
    let listener = silent_listener();
    let url = format!(
        "postgres://app:unused@127.0.0.1:{}/app",
        listener.local_addr().unwrap().port()
    );
    let started = Instant::now();

    let output = Scratch::new().run(
        &["migrate"],
        &[
            ("DATABASE_URL", &url),
            ("DATABASE_WAIT_TIMEOUT", wait),
            ("DATABASE_ACQUIRE_TIMEOUT", acquire),
        ],
    );

    (entries(&output), output.status.code(), started.elapsed())
}

#[test]
fn an_attempt_is_cut_at_the_time_left_of_the_wait() {
    // An attempt that is not cut would last the whole acquire timeout of 10 s, far past the bound.
    let (log, status, elapsed) = migrate_against_a_silent_database("1500ms", "10s");

    assert_eq!(status, Some(1));
    assert_waited_then_failed(&log, 1, "timeout");
    assert!(elapsed >= Duration::from_millis(1500), "{elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(1500) + MARGIN,
        "the attempt ran past the timeout: {elapsed:?}"
    );
}

#[test]
fn the_whole_wait_ends_within_the_timeout_and_no_attempt_starts_after_it() {
    let (log, status, elapsed) = migrate_against_a_silent_database("2500ms", "2s");

    assert_eq!(status, Some(1));
    assert_waited_then_failed(&log, 1, "timeout");
    assert!(elapsed >= Duration::from_millis(2500), "{elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(2500) + MARGIN,
        "the wait ran past the timeout: {elapsed:?}"
    );
}

#[test]
fn a_silent_database_is_attempted_again_while_time_is_left() {
    let (log, status, elapsed) = migrate_against_a_silent_database("3s", "1s");

    assert_eq!(status, Some(1));
    assert_waited_then_failed(&log, 2, "timeout");
    assert!(
        elapsed < Duration::from_secs(3) + MARGIN,
        "the wait ran past the timeout: {elapsed:?}"
    );
}

#[test]
fn a_missing_database_url_is_named_and_rejected() {
    let output = Scratch::new().run(&["migrate"], &[]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        problems(&entries(&output)),
        [("DATABASE_URL", "is required")]
    );
}

#[test]
fn an_invalid_wait_timeout_is_named_and_rejected() {
    let output = Scratch::new().run(
        &["migrate", "revert"],
        &[
            ("DATABASE_URL", DEAD_DATABASE_URL),
            ("DATABASE_WAIT_TIMEOUT", "soon"),
        ],
    );

    assert_eq!(output.status.code(), Some(2));
    let log = stderr(&output);
    assert_eq!(problems(&entries(&output))[0].0, "DATABASE_WAIT_TIMEOUT");
    assert!(!log.contains("soon"), "the value is not echoed: {log}");
}

#[test]
fn a_log_that_cannot_be_written_changes_no_exit_status() {
    let scratch = Scratch::new();
    let mut command = scratch.service(&["migrate"], &[]);
    command.stderr(Stdio::from(
        File::options().write(true).open("/dev/full").unwrap(),
    ));

    let status = command.status().unwrap();

    assert_eq!(status.code(), Some(2));
}
