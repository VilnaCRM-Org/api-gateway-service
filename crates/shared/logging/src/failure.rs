//! The entry of a call that failed: what was done, with which dependency, and why it failed.

use std::error::Error;
use std::io;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::scrub::clean;

/// What a service depends on. The words of the health check are used where it has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dependency {
    /// PostgreSQL.
    Database,
    /// Valkey.
    Cache,
    /// Kafka.
    MessageBroker,
    /// The store of the access log.
    LogStore,
    /// The API of the cluster.
    Kubernetes,
    /// Another service that is called over HTTP.
    Upstream,
    /// The relay of the feature flags.
    FeatureFlags,
    /// The mail server.
    MailServer,
    /// A file, a directory or a standard stream.
    FileSystem,
    /// The client of a request, whose connection failed.
    Client,
    /// The service itself: its configuration, its tasks and its own rules.
    Process,
}

impl Dependency {
    /// The value of the field `dependency`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Cache => "cache",
            Self::MessageBroker => "message_broker",
            Self::LogStore => "log_store",
            Self::Kubernetes => "kubernetes",
            Self::Upstream => "upstream",
            Self::FeatureFlags => "feature_flags",
            Self::MailServer => "mail_server",
            Self::FileSystem => "file_system",
            Self::Client => "client",
            Self::Process => "process",
        }
    }
}

/// Why a call failed, as a fixed word that a query and an alert can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// No answer within the limit.
    Timeout,
    /// Nothing listens at the address.
    ConnectionRefused,
    /// The connection ended before the answer.
    ConnectionLost,
    /// The dependency cannot be reached or says that it cannot serve.
    Unavailable,
    /// The TLS handshake or a certificate failed.
    Tls,
    /// The credentials were refused.
    Authentication,
    /// The credentials may not do this.
    PermissionDenied,
    /// What was asked for does not exist.
    NotFound,
    /// Another writer was first, or a rule of uniqueness was broken.
    Conflict,
    /// An answer, a file or a message cannot be read.
    InvalidData,
    /// The dependency refused the content of the call.
    Rejected,
    /// A limit of the service or of the dependency is reached.
    Overloaded,
    /// The call was given up, for example at a shutdown.
    Canceled,
    /// A setting is wrong.
    Configuration,
    /// The code panicked.
    Panic,
    /// A rule that always holds was broken.
    InvariantBroken,
    /// Any other cause; the text of the error says more.
    Other,
}

impl ErrorKind {
    /// The value of the field `error.kind`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::ConnectionRefused => "connection_refused",
            Self::ConnectionLost => "connection_lost",
            Self::Unavailable => "unavailable",
            Self::Tls => "tls",
            Self::Authentication => "authentication",
            Self::PermissionDenied => "permission_denied",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::InvalidData => "invalid_data",
            Self::Rejected => "rejected",
            Self::Overloaded => "overloaded",
            Self::Canceled => "canceled",
            Self::Configuration => "configuration",
            Self::Panic => "panic",
            Self::InvariantBroken => "invariant_broken",
            Self::Other => "other",
        }
    }
}

/// What an error of a client library means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    /// The kind.
    pub kind: ErrorKind,
    /// The code of the dependency (an SQLSTATE, a status, the name of a broker error), if any.
    pub code: Option<String>,
}

impl From<ErrorKind> for Classified {
    fn from(kind: ErrorKind) -> Self {
        Self { kind, code: None }
    }
}

/// Reads one error of a chain; `None` when it says nothing and the next one should be asked.
pub type Classifier = fn(&(dyn Error + 'static)) -> Option<Classified>;

static CLASSIFIER: OnceLock<Classifier> = OnceLock::new();

/// Gives the process the classifier of the client libraries that the service uses. The first one
/// stays; this crate itself knows the errors of the standard library only.
pub fn install_classifier(classifier: Classifier) {
    let _installed = CLASSIFIER.get_or_init(|| classifier);
}

/// The kinds of the I/O errors that say something about the dependency.
const IO_KINDS: [(io::ErrorKind, ErrorKind); 14] = [
    (
        io::ErrorKind::ConnectionRefused,
        ErrorKind::ConnectionRefused,
    ),
    (io::ErrorKind::ConnectionReset, ErrorKind::ConnectionLost),
    (io::ErrorKind::ConnectionAborted, ErrorKind::ConnectionLost),
    (io::ErrorKind::BrokenPipe, ErrorKind::ConnectionLost),
    (io::ErrorKind::NotConnected, ErrorKind::ConnectionLost),
    (io::ErrorKind::UnexpectedEof, ErrorKind::ConnectionLost),
    (io::ErrorKind::HostUnreachable, ErrorKind::Unavailable),
    (io::ErrorKind::NetworkUnreachable, ErrorKind::Unavailable),
    (io::ErrorKind::TimedOut, ErrorKind::Timeout),
    (io::ErrorKind::PermissionDenied, ErrorKind::PermissionDenied),
    (io::ErrorKind::NotFound, ErrorKind::NotFound),
    (io::ErrorKind::AddrInUse, ErrorKind::Conflict),
    (io::ErrorKind::InvalidData, ErrorKind::InvalidData),
    (io::ErrorKind::InvalidInput, ErrorKind::InvalidData),
];

fn of_io(error: &(dyn Error + 'static)) -> Option<Classified> {
    // A client that shares its error keeps it in an `Arc`, which is a link of the chain by itself.
    let error = error
        .downcast_ref::<io::Error>()
        .or_else(|| error.downcast_ref::<Arc<io::Error>>().map(Arc::as_ref))?;
    let kind = error.kind();
    if kind == io::ErrorKind::NotConnected && error.source().is_some() {
        return None;
    }
    IO_KINDS
        .iter()
        .find(|(known, _)| *known == kind)
        .map(|(_, meaning)| (*meaning).into())
}

/// The error and every error behind it, outermost first.
fn chain<'error>(
    error: &'error (dyn Error + 'static),
) -> impl Iterator<Item = &'error (dyn Error + 'static)> {
    std::iter::successors(Some(error), |&outer| outer.source())
}

/// The first meaning that an error of the chain has, outermost first.
fn classify(error: &(dyn Error + 'static), known: Option<&Classifier>) -> Classified {
    chain(error)
        .find_map(|link| known.and_then(|known| known(link)).or_else(|| of_io(link)))
        .unwrap_or_else(|| ErrorKind::Other.into())
}

/// The texts of the chain joined with `: `, scrubbed. A text that the error before it repeats at its
/// end is written once.
#[must_use]
pub fn scrubbed_chain(error: &(dyn Error + 'static)) -> String {
    let mut texts = String::new();
    for text in chain(error).map(ToString::to_string) {
        if !texts.is_empty() {
            if texts.ends_with(&text) {
                continue;
            }
            texts.push_str(": ");
        }
        texts.push_str(&text);
    }
    clean(&texts)
}

/// A call that failed. [`log_failure!`](crate::log_failure!) writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyFailure {
    operation: &'static str,
    dependency: Dependency,
    classified: Classified,
    error: Option<String>,
    duration: Option<Duration>,
    attempt: Option<u32>,
}

impl DependencyFailure {
    /// The failure of `operation` with an error: its kind and code are read from the chain.
    #[must_use]
    pub fn caused_by(
        operation: &'static str,
        dependency: Dependency,
        error: &(dyn Error + 'static),
    ) -> Self {
        Self {
            classified: classify(error, CLASSIFIER.get()),
            error: Some(scrubbed_chain(error)),
            ..Self::of_kind(operation, dependency, ErrorKind::Other)
        }
    }

    /// The failure of `operation` for which there is no error value, such as a broken rule.
    #[must_use]
    pub const fn of_kind(operation: &'static str, dependency: Dependency, kind: ErrorKind) -> Self {
        Self {
            operation,
            dependency,
            classified: Classified { kind, code: None },
            error: None,
            duration: None,
            attempt: None,
        }
    }

    /// The same failure with `kind` where the chain says nothing about it.
    #[must_use]
    pub fn or_kind(mut self, kind: ErrorKind) -> Self {
        if self.classified.kind == ErrorKind::Other {
            self.classified.kind = kind;
        }
        self
    }

    /// The same failure with the code of the dependency.
    #[must_use]
    pub fn with_code<C: Into<String>>(mut self, code: C) -> Self {
        self.classified.code = Some(code.into());
        self
    }

    /// The same failure with how long the call took.
    #[must_use]
    pub const fn after(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    /// The same failure with the number of the attempt, 1 for the first.
    #[must_use]
    pub const fn on_attempt(mut self, attempt: u32) -> Self {
        self.attempt = Some(attempt);
        self
    }

    /// The field `operation`.
    #[must_use]
    pub const fn operation(&self) -> &'static str {
        self.operation
    }

    /// The field `dependency`.
    #[must_use]
    pub const fn dependency(&self) -> &'static str {
        self.dependency.as_str()
    }

    /// The field `error.kind`.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        self.classified.kind.as_str()
    }

    /// The field `error.code`.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        self.classified.code.as_deref()
    }

    /// The field `error`: the scrubbed texts of the chain.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The field `duration_ms`.
    #[must_use]
    pub fn duration_ms(&self) -> Option<u64> {
        self.duration
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
    }

    /// The field `attempt`.
    #[must_use]
    pub const fn attempt(&self) -> Option<u32> {
        self.attempt
    }
}

/// Writes one [`DependencyFailure`] at `WARN` or `ERROR`, with the module of the caller as target.
///
/// This is the only way to log an error value: `cargo xtask log-policy` refuses `error = %error` in
/// any other log statement. Log a failure once, where the cause is known, and return the error of
/// the port. More fields of the list follow the message after a `;`.
///
/// ```
/// use shared_logging::{Dependency, DependencyFailure, log_failure};
///
/// let error = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
/// let failure = DependencyFailure::caused_by("outbox.listen", Dependency::Database, &error);
/// log_failure!(WARN, failure, "the outbox listener could not connect");
/// log_failure!(ERROR, failure, "the outbox listener gave up"; task = "outbox");
/// ```
#[macro_export]
macro_rules! log_failure {
    ($level:ident, $failure:expr, $message:expr $(; $($fields:tt)+)?) => {{
        let failure: &$crate::failure::DependencyFailure = &$failure;
        $crate::tracing::event!(
            $crate::tracing::Level::$level,
            operation = failure.operation(),
            dependency = failure.dependency(),
            error.kind = failure.kind(),
            error.code = failure.code(),
            error = failure.error(),
            duration_ms = failure.duration_ms(),
            attempt = failure.attempt(),
            $($($fields)+,)?
            "{}",
            $message
        );
    }};
}

#[cfg(test)]
mod tests;
