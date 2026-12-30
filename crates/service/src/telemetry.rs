//! Logging: the JSON subscriber and the panic hook (AD-13).

use shared_domain::BoxError;
use shared_logging::format::level_filter;
use shared_logging::{Classified, JsonLines, failure, panic};
use tracing::Subscriber;
use tracing_appender::non_blocking::{NonBlocking, NonBlockingBuilder, WorkerGuard};
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::JsonFields;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::bootstrap::gateway::metrics::Metrics;

pub mod client_errors;
pub mod fields;
pub mod identity;
pub mod transport_errors;

use identity::{Origin, service_name};

/// The repository of the service, whose name is the field `service` of every line.
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// Level filter of a command that has no `LOG_LEVEL`, and of the report of an invalid
/// configuration.
const DEFAULT_LEVEL: &str = "info,sqlx=warn";

/// `writer` behind a thread of its own, so that no tokio worker waits for it.
///
/// A log entry is handed over a bounded queue (Story 2.3 of #23, FR-11), so the thread that logs
/// does not wait for standard output while the queue has room. No entry is dropped: when the queue is full, the thread that logs waits for room. The entries
/// still queued are written when the returned guard drops, so the caller holds it until it exits.
pub fn non_blocking<W>(writer: W) -> (NonBlocking, WorkerGuard)
where
    W: std::io::Write + Send + 'static,
{
    NonBlockingBuilder::default()
        .lossy(false)
        .thread_name("log-writer")
        .finish(writer)
}

/// The subscriber that [`init`] installs, for a caller that scopes it to a future.
///
/// # Errors
///
/// Returns an error when the directives are invalid, or switch on `debug` or `trace` outside
/// `APP_ENV=dev`.
pub fn subscriber<W>(
    directives: &str,
    writer: W,
) -> Result<impl Subscriber + Send + Sync + use<W>, BoxError>
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let origin = Origin::from_environment();
    let filter = level_filter(directives, origin.is_development())?;
    let log = tracing_subscriber::fmt::layer()
        .log_internal_errors(false)
        .event_format(JsonLines::new(
            origin.identity(service_name(REPOSITORY)),
            fields::SERVICE,
        ))
        .fmt_fields(JsonFields::new())
        .with_writer(writer)
        .with_filter(filter);
    Ok(tracing_subscriber::registry()
        .with(log)
        .with(Metrics::global().layer()))
}

/// Installs the JSON subscriber on `writer`, the classifier of the client errors and the panic
/// hook that writes the `panic` entry.
///
/// Every line is one JSON object of `shared_logging`: only listed fields, every text scrubbed, the
/// innermost span as `span`, every open span as `spans`, and the `request_id` of the request on the
/// top level.
///
/// The level filter takes `tracing_subscriber::EnvFilter` directives and applies to the JSON log
/// only: the metric events of Story 16.2 reach the registry of the process at every level.
///
/// # Errors
///
/// Returns an error when the directives are refused or a subscriber is already installed.
pub fn init<W>(directives: &str, writer: W) -> Result<(), BoxError>
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    subscriber(directives, writer)?.try_init()?;
    failure::install_classifier(classify);
    panic::install_hook();
    Ok(())
}

/// The meaning of an error of any client library of the service.
fn classify(error: &(dyn std::error::Error + 'static)) -> Option<Classified> {
    client_errors::classify(error).or_else(|| transport_errors::classify(error))
}

/// Starts the log of a command that is no server. It goes to standard error, because standard
/// output may hold the result of the command. A log that is already there stays.
pub fn init_command() {
    let _already_installed = init(DEFAULT_LEVEL, std::io::stderr);
}

/// Starts the log of a server whose configuration cannot be used, `LOG_LEVEL` included.
pub(crate) fn init_server() {
    let _already_installed = init(DEFAULT_LEVEL, std::io::stdout);
}

#[cfg(test)]
mod tests;
