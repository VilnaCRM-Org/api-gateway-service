use std::borrow::Cow;
use std::error::Error;
use std::{fmt, io};

use rstest::rstest;
use sqlx::error::{DatabaseError, ErrorKind};

use super::is_passing;

#[rstest]
#[case(io::ErrorKind::ConnectionRefused, true)]
#[case(io::ErrorKind::TimedOut, true)]
#[case(io::ErrorKind::HostUnreachable, true)]
#[case(io::ErrorKind::UnexpectedEof, true)]
#[case(io::ErrorKind::NotFound, false)]
#[case(io::ErrorKind::InvalidData, false)]
fn a_network_failure_passes_and_a_missing_or_untrusted_certificate_does_not(
    #[case] kind: io::ErrorKind,
    #[case] passing: bool,
) {
    assert_eq!(is_passing(&sqlx::Error::Io(io::Error::from(kind))), passing);
}

#[test]
fn an_error_of_the_settings_does_not_pass() {
    let tls = sqlx::Error::Tls("the certificate is not trusted".into());

    assert!(!is_passing(&tls));
    assert!(!is_passing(&sqlx::Error::Protocol("unexpected".to_owned())));
}

/// An answer of the server with the SQLSTATE `code`.
#[derive(Debug)]
struct Answer(&'static str);

impl fmt::Display for Answer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl Error for Answer {}

impl DatabaseError for Answer {
    fn message(&self) -> &str {
        self.0
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(self.0))
    }

    fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

#[rstest]
#[case::admin_shutdown("57P01", true)]
#[case::crash_shutdown("57P02", true)]
#[case::cannot_connect_now("57P03", true)]
#[case::too_many_connections("53300", true)]
#[case::invalid_password("28P01", false)]
#[case::no_such_database("3D000", false)]
fn a_server_that_will_accept_a_connection_later_passes(
    #[case] code: &'static str,
    #[case] passing: bool,
) {
    let answer = sqlx::Error::Database(Box::new(Answer(code)));

    assert_eq!(is_passing(&answer), passing);
}
