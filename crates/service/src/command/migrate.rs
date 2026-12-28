//! `service migrate` and `service migrate revert`: wait for the database, then apply every pending
//! migration or revert the most recently applied one. Output is plain text.

use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;

use shared_infrastructure::persistence::{MIGRATOR, connect_lazy};
use sqlx::PgPool;
use sqlx::migrate::Migrate as _;

use crate::cli::{MigrateAction, MigrateArgs};
use crate::command::database::{Wait, wait_for_database};
use crate::command::{self, REJECTED};
use crate::config::{ConfigErrors, MigrateSettings};

/// Applies the pending migrations (`applied <n> migration(s)`) or, with the action `revert`,
/// reverts the most recent one (`reverted <version>` or `nothing to revert`).
///
/// Returns 0 on success, 1 when the database stays unreachable, refuses the login or a migration fails (the error is
/// printed as `error: <message>`) and 2 for an invalid configuration, which is reported as one
/// line `<VARIABLE>: <reason>` per problem.
pub fn run(args: MigrateArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let action = args.action;
    let settings = command::with_secrets(args).and_then(|args| MigrateSettings::from_args(&args));
    let outcome = match settings {
        Ok(settings) => execute(&settings, action, stdout, stderr).map_err(Failure::Run),
        Err(errors) => Err(Failure::Rejected(errors)),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Run(error)) => command::failure(&*error, stderr),
        Err(Failure::Rejected(errors)) => reject(&errors, stderr)
            .map_or_else(|error| command::failure(&error, stderr), |()| rejected()),
    }
}

enum Failure {
    Run(Box<dyn Error>),
    Rejected(ConfigErrors),
}

fn rejected() -> ExitCode {
    ExitCode::from(REJECTED)
}

fn reject(errors: &ConfigErrors, stderr: &mut dyn Write) -> io::Result<()> {
    for problem in errors.problems() {
        writeln!(stderr, "{}: {}", problem.variable, problem.reason)?;
    }
    Ok(())
}

fn execute(
    settings: &MigrateSettings,
    action: Option<MigrateAction>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), Box<dyn Error>> {
    // The report goes through `dyn Write` values that cannot cross threads, so the asynchronous
    // parts are small futures driven one at a time and every line is written between them.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    let pool = connect_lazy(&settings.database)?;
    let wait = Wait::new(settings.wait_timeout, settings.database.acquire_timeout);
    wait_for_database(&runtime, &pool, wait, stderr)?;
    match action {
        None => {
            let applied = runtime.block_on(apply(&pool))?;
            writeln!(stdout, "applied {applied} migration(s)")?;
        }
        Some(MigrateAction::Revert) => match runtime.block_on(revert(&pool))? {
            Some(version) => writeln!(stdout, "reverted {version}")?,
            None => writeln!(stdout, "nothing to revert")?,
        },
    }
    Ok(())
}

/// Applies every pending migration and returns how many were applied.
async fn apply(pool: &PgPool) -> Result<usize, Box<dyn Error>> {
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
    Ok(after.saturating_sub(before))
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
