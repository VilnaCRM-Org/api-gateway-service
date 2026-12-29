//! `service migrate` and `service migrate revert`: wait for the database, then apply every pending
//! migration or revert the most recently applied one. It runs as a Job, so everything it says is a
//! log entry.

use std::error::Error;
use std::process::ExitCode;

use shared_infrastructure::persistence::{MIGRATOR, connect_lazy};
use shared_logging::Dependency;
use sqlx::migrate::Migrate as _;
use sqlx::{Connection as _, PgConnection, PgPool};

use crate::cli::{MigrateAction, MigrateArgs};
use crate::command::database::{Wait, wait_for_database};
use crate::command::{self, serve};
use crate::config::MigrateSettings;
use crate::telemetry;

/// Reads the role from the setting `service.runtime_role` of its transaction.
const RUNTIME_RIGHTS: &str = include_str!("migrate/runtime_rights.sql");

/// Applies the pending migrations or, with the action `revert`, reverts the most recent one.
///
/// The entry is `applied the pending migrations` with their `count`, `reverted the migration` with
/// its `version`, or `nothing to revert`.
///
/// With `DATABASE_RUNTIME_ROLE` the first also sets the rights of that role on the tables.
///
/// Returns 0 on success, 1 when the database stays unreachable, refuses the login or a migration
/// fails (the entry `command failed` says why) and 2 for an invalid configuration, which is one
/// entry `invalid configuration` per problem.
pub fn run(args: MigrateArgs) -> ExitCode {
    telemetry::init_command();
    let action = args.action;
    let settings = command::with_secrets(args).and_then(|args| MigrateSettings::from_args(&args));
    let settings = match settings {
        Ok(settings) => settings,
        Err(errors) => return serve::report(&errors),
    };
    match execute(&settings, action) {
        Ok(done) => {
            log_done(done);
            ExitCode::SUCCESS
        }
        Err(error) => command::failure("database.migrate", Dependency::Database, &*error),
    }
}

/// What the command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Done {
    /// So many migrations were pending.
    Applied(usize),
    /// The migration of this version is not applied any more.
    Reverted(i64),
    /// No migration was applied.
    Nothing,
}

fn log_done(done: Done) {
    let message = match done {
        Done::Applied(_) => "applied the pending migrations",
        Done::Reverted(_) => "reverted the migration",
        Done::Nothing => "nothing to revert",
    };
    let (count, version) = match done {
        Done::Applied(count) => (Some(count), None),
        Done::Reverted(version) => (None, Some(version)),
        Done::Nothing => (None, None),
    };
    tracing::info!(count, version, "{message}");
}

/// Waits for the database, does the action and says what was done.
fn execute(
    settings: &MigrateSettings,
    action: Option<MigrateAction>,
) -> Result<Done, Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    let pool = connect_lazy(&settings.database)?;
    let wait = Wait::new(settings.wait_timeout, settings.database.acquire_timeout);
    wait_for_database(&runtime, &pool, wait)?;
    Ok(match action {
        None => Done::Applied(runtime.block_on(apply(&pool, settings.runtime_role.as_deref()))?),
        Some(MigrateAction::Revert) => runtime
            .block_on(revert(&pool))?
            .map_or(Done::Nothing, Done::Reverted),
    })
}

/// Applies every pending migration, sets the rights of the runtime role, and returns how many were applied.
async fn apply(pool: &PgPool, runtime_role: Option<&str>) -> Result<usize, Box<dyn Error>> {
    let mut connection = pool.acquire().await?;
    connection
        .ensure_migrations_table(&MIGRATOR.table_name)
        .await?;
    let before = connection
        .list_applied_migrations(&MIGRATOR.table_name)
        .await?
        .len();
    MIGRATOR.run(&mut *connection).await?;
    let after = connection
        .list_applied_migrations(&MIGRATOR.table_name)
        .await?
        .len();
    if let Some(role) = runtime_role {
        set_rights(&mut connection, role).await?;
    }
    Ok(after.saturating_sub(before))
}

/// Gives `role` exactly the rights that the service needs, all or none of them.
async fn set_rights(connection: &mut PgConnection, role: &str) -> Result<(), sqlx::Error> {
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT set_config('service.runtime_role', $1, true)")
        .bind(role)
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(RUNTIME_RIGHTS)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await
}

/// Reverts the most recently applied migration and returns its version, or `None` when no
/// migration is applied.
async fn revert(pool: &PgPool) -> Result<Option<i64>, Box<dyn Error>> {
    let mut connection = pool.acquire().await?;
    connection
        .ensure_migrations_table(&MIGRATOR.table_name)
        .await?;
    let applied = connection
        .list_applied_migrations(&MIGRATOR.table_name)
        .await?;
    let Some(latest) = applied.last() else {
        return Ok(None);
    };
    // `undo` reverts every applied version above its target; the latest is the highest applied.
    MIGRATOR
        .undo(&mut *connection, latest.version.saturating_sub(1))
        .await?;
    Ok(Some(latest.version))
}
