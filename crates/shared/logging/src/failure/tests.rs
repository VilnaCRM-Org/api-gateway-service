use std::error::Error;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use rstest::rstest;

use super::{
    Classified, Dependency, DependencyFailure, ErrorKind, chain, classify, install_classifier,
    scrubbed_chain,
};

/// An error with a text of its own and maybe one behind it.
#[derive(Debug)]
struct Layer(&'static str, Option<Box<dyn Error + Send + Sync + 'static>>);

impl fmt::Display for Layer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl Error for Layer {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        let source = self.1.as_deref()?;
        Some(source)
    }
}

fn over(text: &'static str, source: impl Error + Send + Sync + 'static) -> Layer {
    Layer(text, Some(Box::new(source)))
}

fn known(error: &(dyn Error + 'static)) -> Option<Classified> {
    error
        .downcast_ref::<Layer>()
        .filter(|layer| layer.0 == "refused by the broker")
        .map(|_layer| Classified {
            kind: ErrorKind::Rejected,
            code: Some("42".to_owned()),
        })
}

#[test]
fn the_chain_is_written_outermost_first_without_repeats_and_scrubbed() {
    let error = over(
        "query failed: connection lost",
        over("connection lost", Layer("password=hunter2", None)),
    );

    assert_eq!(chain(&error).count(), 3);
    assert_eq!(
        scrubbed_chain(&error),
        "query failed: connection lost: password=[REDACTED]"
    );
}

#[rstest]
#[case(io::ErrorKind::ConnectionRefused, "connection_refused")]
#[case(io::ErrorKind::ConnectionReset, "connection_lost")]
#[case(io::ErrorKind::ConnectionAborted, "connection_lost")]
#[case(io::ErrorKind::BrokenPipe, "connection_lost")]
#[case(io::ErrorKind::NotConnected, "connection_lost")]
#[case(io::ErrorKind::UnexpectedEof, "connection_lost")]
#[case(io::ErrorKind::HostUnreachable, "unavailable")]
#[case(io::ErrorKind::NetworkUnreachable, "unavailable")]
#[case(io::ErrorKind::TimedOut, "timeout")]
#[case(io::ErrorKind::PermissionDenied, "permission_denied")]
#[case(io::ErrorKind::NotFound, "not_found")]
#[case(io::ErrorKind::AddrInUse, "conflict")]
#[case(io::ErrorKind::InvalidData, "invalid_data")]
#[case(io::ErrorKind::InvalidInput, "invalid_data")]
#[case(io::ErrorKind::Other, "other")]
fn an_io_error_anywhere_in_the_chain_gives_the_kind(
    #[case] kind: io::ErrorKind,
    #[case] word: &str,
) {
    let error = over("the call failed", io::Error::from(kind));

    assert_eq!(classify(&error, None).kind.as_str(), word);
}

#[test]
fn an_error_that_a_client_shares_gives_the_kind() {
    let refused = Arc::new(io::Error::from(io::ErrorKind::ConnectionRefused));
    let wrapped = io::Error::new(io::ErrorKind::NotConnected, over("no broker", refused));

    assert_eq!(classify(&wrapped, None).kind, ErrorKind::ConnectionRefused);
}

#[test]
fn an_io_error_that_says_more_than_its_cause_gives_the_kind() {
    let cause = io::Error::from(io::ErrorKind::ConnectionRefused);
    let late = io::Error::new(io::ErrorKind::TimedOut, over("late", cause));

    assert_eq!(classify(&late, None).kind, ErrorKind::Timeout);
}

#[test]
fn the_classifier_of_the_service_is_asked_first() {
    let error = over(
        "refused by the broker",
        io::Error::from(io::ErrorKind::TimedOut),
    );
    assert_eq!(classify(&error, None).kind, ErrorKind::Timeout);

    install_classifier(known);
    install_classifier(|_error| None);

    let failure = DependencyFailure::caused_by("event.publish", Dependency::MessageBroker, &error);
    assert_eq!(failure.kind(), "rejected");
    assert_eq!(failure.code(), Some("42"));
    assert_eq!(failure.or_kind(ErrorKind::Timeout).kind(), "rejected");
}

#[test]
fn a_failure_carries_what_the_caller_knows() {
    let failure = DependencyFailure::of_kind("rate.count", Dependency::Cache, ErrorKind::Other)
        .or_kind(ErrorKind::Overloaded)
        .with_code("OOM")
        .after(Duration::from_millis(1_500))
        .on_attempt(3);

    assert_eq!(failure.operation(), "rate.count");
    assert_eq!(failure.dependency(), "cache");
    assert_eq!(failure.kind(), "overloaded");
    assert_eq!(failure.code(), Some("OOM"));
    assert_eq!(failure.error(), None);
    assert_eq!(failure.duration_ms(), Some(1_500));
    assert_eq!(failure.attempt(), Some(3));
}

#[test]
fn every_word_is_fixed_and_named_once() {
    let dependencies = [
        (Dependency::Database, "database"),
        (Dependency::Cache, "cache"),
        (Dependency::MessageBroker, "message_broker"),
        (Dependency::LogStore, "log_store"),
        (Dependency::Kubernetes, "kubernetes"),
        (Dependency::Upstream, "upstream"),
        (Dependency::FeatureFlags, "feature_flags"),
        (Dependency::MailServer, "mail_server"),
        (Dependency::FileSystem, "file_system"),
        (Dependency::Client, "client"),
        (Dependency::Process, "process"),
    ];
    let kinds = [
        (ErrorKind::Unavailable, "unavailable"),
        (ErrorKind::Tls, "tls"),
        (ErrorKind::Authentication, "authentication"),
        (ErrorKind::Overloaded, "overloaded"),
        (ErrorKind::Canceled, "canceled"),
        (ErrorKind::Configuration, "configuration"),
        (ErrorKind::Panic, "panic"),
        (ErrorKind::InvariantBroken, "invariant_broken"),
        (ErrorKind::Rejected, "rejected"),
    ];

    for (dependency, word) in dependencies {
        assert_eq!(dependency.as_str(), word);
    }
    for (kind, word) in kinds {
        assert_eq!(kind.as_str(), word);
    }
}
