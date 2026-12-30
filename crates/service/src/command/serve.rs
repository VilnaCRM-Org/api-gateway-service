//! `service serve`: binds the listener, serves until SIGTERM or SIGINT and drains (AD-15).
//!
//! Every line it writes is one JSON log entry on standard output (NFR31).

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use shared_domain::BoxError;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::net::TcpListener;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::watch;

use crate::bootstrap::{self, Adapters, TaskMode, TaskStop, TaskSupervisor};
use crate::command::database;
use crate::config::{AppEnv, Config, ConfigErrors, ConfigProblem};
use crate::telemetry;

/// Time the runtime gets to drop what is left after a forced shutdown.
pub(super) const FORCED_EXIT_LIMIT: Duration = Duration::from_secs(1);

/// How the server stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shutdown {
    /// Every connection finished within the grace period.
    Drained,
    /// The grace period ended with a connection still open.
    Forced,
}

/// The handlers of SIGTERM and SIGINT. They are installed before the `listening` entry is
/// written, so a signal sent as soon as that entry is read is never lost.
pub(super) struct Signals {
    terminate: Signal,
    interrupt: Signal,
}

impl Signals {
    pub(super) fn install() -> std::io::Result<Self> {
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    /// Waits for the first signal and names it.
    pub(super) async fn received(mut self) -> &'static str {
        tokio::select! {
            _ = self.terminate.recv() => "SIGTERM",
            _ = self.interrupt.recv() => "SIGINT",
        }
    }
}

/// The mode of FR1 as it is written in `APP_ENV`.
pub(super) const fn mode(app_env: AppEnv) -> &'static str {
    match app_env {
        AppEnv::Dev => "dev",
        AppEnv::Test => "test",
        AppEnv::Prod => "prod",
    }
}

fn log_listening(addr: SocketAddr, env: &str) {
    tracing::info!(%addr, env, version = env!("CARGO_PKG_VERSION"), "listening");
}

pub(super) fn log_signal(name: &str) {
    tracing::info!(signal = name, "shutdown signal received");
}

pub(super) fn log_forced(grace_period: Duration) {
    let grace_period_ms = u64::try_from(grace_period.as_millis()).unwrap_or(u64::MAX);
    tracing::warn!(grace_period_ms, "grace period elapsed, forcing shutdown");
}

pub(super) fn log_stopped() {
    tracing::info!("stopped");
}

fn log_invalid(problem: &ConfigProblem) {
    let failure = DependencyFailure::of_kind(
        "configuration.load",
        Dependency::Process,
        ErrorKind::Configuration,
    );
    let (variable, reason) = (problem.variable, problem.reason.as_str());
    log_failure!(ERROR, failure, "invalid configuration"; variable, reason);
}

fn log_failed(error: &BoxError) {
    let failure =
        DependencyFailure::caused_by("service.serve", Dependency::Process, error.as_ref());
    log_failure!(ERROR, failure, "serve failed");
}

/// Completes when the stop flag is set; the graceful shutdown of the server waits for it.
pub(super) async fn stopped(mut stopping: watch::Receiver<bool>) {
    // log-policy: a flag without a sender means the same: stop
    drop(stopping.wait_for(|stopping| *stopping).await);
}

#[expect(
    clippy::disallowed_methods,
    reason = "the serve command owns the listening socket"
)]
async fn bind(config: &Config) -> std::io::Result<TcpListener> {
    TcpListener::bind((config.host, config.port)).await
}

/// Waits for the server and for the per-replica tasks within the grace period; the stop flag is set.
async fn drain(
    server: tokio::task::JoinHandle<std::io::Result<()>>,
    tasks: TaskSupervisor,
    grace_period: Duration,
) -> Result<Shutdown, BoxError> {
    let (server_end, tasks_end) = tokio::join!(
        tokio::time::timeout(grace_period, server),
        tasks.stop(grace_period)
    );
    match (server_end, tasks_end) {
        (Ok(joined), TaskStop::Drained) => {
            joined??;
            log_stopped();
            Ok(Shutdown::Drained)
        }
        (Ok(joined), TaskStop::Aborted { .. }) => {
            joined??;
            log_forced(grace_period);
            Ok(Shutdown::Forced)
        }
        (Err(_elapsed), _) => {
            log_forced(grace_period);
            Ok(Shutdown::Forced)
        }
    }
}

/// Wires the application, registers IAM's own specifications, binds, starts the per-replica tasks,
/// serves and drains. The registration is the first contact with the database; it fails the start
/// when the database cannot be reached, and the entry `serve failed` names the cause. A replica that cannot bind its listener starts no task, so
/// it never leads a singleton task such as the outbox relay.
async fn serve(config: &Config) -> Result<Shutdown, BoxError> {
    let signals = Signals::install()?;
    let adapters = Adapters::connect(config)?;
    if let Err(error) = bootstrap::register_iam_specs(&adapters).await {
        // The pool only says that its wait is over: one direct connection names the cause.
        database::connect_once(&config.database).await?;
        return Err(error.into());
    }
    let listener = bind(config).await?;
    let addr = listener.local_addr()?;
    let (stop, stopping) = watch::channel(false);
    let tasks = bootstrap::start_tasks(&adapters, TaskMode::Serve, stopping.clone());
    let router = bootstrap::router(adapters, config)?;
    log_listening(addr, mode(config.app_env));
    let server = axum::serve(listener, router).with_graceful_shutdown(stopped(stopping));
    let server = tokio::spawn(async move { server.await });
    log_signal(signals.received().await);
    stop.send_replace(true);
    drain(server, tasks, config.shutdown_grace_period).await
}

fn start(config: &Config) -> Result<Shutdown, BoxError> {
    telemetry::init(&config.log_level, std::io::stdout)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(serve(config));
    // Connections that are still open are dropped here, within a bounded time.
    runtime.shutdown_timeout(FORCED_EXIT_LIMIT);
    outcome
}

fn failed(error: &BoxError) -> ExitCode {
    log_failed(error);
    ExitCode::FAILURE
}

/// Serves until a signal arrives: 0 when every request finished, 1 when the grace period ended
/// with a connection open or the service failed (an entry `serve failed` says why).
pub fn run(config: &Config) -> ExitCode {
    match start(config) {
        Ok(Shutdown::Drained) => ExitCode::SUCCESS,
        Ok(Shutdown::Forced) => ExitCode::FAILURE,
        Err(error) => failed(&error),
    }
}

/// Reports an invalid configuration as one JSON entry per problem on standard output, where the log
/// of a server is, and returns 2.
pub fn reject(errors: &ConfigErrors) -> ExitCode {
    telemetry::init_server();
    report(errors)
}

/// Writes one entry per problem and returns 2.
pub(crate) fn report(errors: &ConfigErrors) -> ExitCode {
    errors.problems().iter().for_each(log_invalid);
    ExitCode::from(crate::command::REJECTED)
}

#[cfg(test)]
mod tests;
