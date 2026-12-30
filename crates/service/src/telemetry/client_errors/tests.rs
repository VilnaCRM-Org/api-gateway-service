use std::borrow::Cow;
use std::error::Error;
use std::fmt;
use std::time::Duration;

use krafka::error::ErrorCode;
use rstest::rstest;
use sqlx::error::ErrorKind as DatabaseErrorKind;

use super::*;

/// A refusal of the database with one SQLSTATE.
#[derive(Debug)]
struct Refusal(Option<&'static str>);

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("refused")
    }
}

impl Error for Refusal {}

impl DatabaseError for Refusal {
    fn message(&self) -> &'static str {
        "refused"
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        self.0.map(Cow::Borrowed)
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

    fn kind(&self) -> DatabaseErrorKind {
        DatabaseErrorKind::Other
    }
}

fn kind_of(error: &(dyn Error + 'static)) -> Option<ErrorKind> {
    classify(error).map(|classified| classified.kind)
}

#[rstest]
#[case::no_right("42501", ErrorKind::PermissionDenied)]
#[case::statement_timeout("57014", ErrorKind::Timeout)]
#[case::lock_timeout("55P03", ErrorKind::Timeout)]
#[case::connection("08006", ErrorKind::ConnectionLost)]
#[case::value("22001", ErrorKind::InvalidData)]
#[case::unique("23505", ErrorKind::Conflict)]
#[case::password("28P01", ErrorKind::Authentication)]
#[case::no_database("3D000", ErrorKind::NotFound)]
#[case::serialization("40001", ErrorKind::Conflict)]
#[case::no_table("42P01", ErrorKind::Rejected)]
#[case::too_many("53300", ErrorKind::Overloaded)]
#[case::shutdown("57P01", ErrorKind::Unavailable)]
#[case::internal("XX000", ErrorKind::Other)]
fn a_refusal_of_the_database_is_read_from_its_sqlstate(
    #[case] state: &'static str,
    #[case] kind: ErrorKind,
) {
    let error = sqlx::Error::Database(Box::new(Refusal(Some(state))));

    let classified = classify(&error).unwrap();

    assert_eq!(classified.kind, kind);
    assert_eq!(classified.code.as_deref(), Some(state));
}

#[test]
fn a_refusal_without_a_state_has_no_code() {
    let error = sqlx::Error::Database(Box::new(Refusal(None)));

    assert_eq!(classify(&error), Some(ErrorKind::Other.into()));
}

#[rstest]
#[case(sqlx::Error::PoolTimedOut, Some(ErrorKind::Timeout))]
#[case(sqlx::Error::PoolClosed, Some(ErrorKind::Canceled))]
#[case(sqlx::Error::WorkerCrashed, Some(ErrorKind::Canceled))]
#[case(sqlx::Error::Tls("unknown issuer".into()), Some(ErrorKind::Tls))]
#[case(sqlx::Error::RowNotFound, Some(ErrorKind::NotFound))]
#[case(sqlx::Error::Protocol("odd".to_owned()), Some(ErrorKind::InvalidData))]
#[case(sqlx::Error::Decode("odd".into()), Some(ErrorKind::InvalidData))]
#[case(sqlx::Error::ColumnDecode { index: "id".to_owned(), source: "odd".into() }, Some(ErrorKind::InvalidData))]
#[case(sqlx::Error::Configuration("odd".into()), Some(ErrorKind::Configuration))]
#[case(sqlx::Error::Io(std::io::ErrorKind::ConnectionRefused.into()), None)]
fn an_error_of_the_database_client_is_classified_or_left_to_its_cause(
    #[case] error: sqlx::Error,
    #[case] kind: Option<ErrorKind>,
) {
    assert_eq!(kind_of(&error), kind);
}

#[rstest]
#[case(
    KrafkaError::auth("TLS handshake failed: unknown issuer"),
    Some(ErrorKind::Tls)
)]
#[case(
    KrafkaError::auth("SASL authentication failed"),
    Some(ErrorKind::Authentication)
)]
#[case(KrafkaError::Timeout { operation: "metadata".to_owned() }, Some(ErrorKind::Timeout))]
#[case(KrafkaError::DeliveryTimeout { possibly_written: false, message: "late".to_owned() }, Some(ErrorKind::Timeout))]
#[case(KrafkaError::config("odd"), Some(ErrorKind::Configuration))]
#[case(KrafkaError::Compression { message: "odd".to_owned() }, Some(ErrorKind::InvalidData))]
#[case(KrafkaError::Serialization { message: "odd".to_owned() }, None)]
fn an_error_of_the_kafka_client_is_classified_or_left_to_its_cause(
    #[case] error: KrafkaError,
    #[case] kind: Option<ErrorKind>,
) {
    assert_eq!(kind_of(&error), kind);
}

#[test]
fn a_refusal_of_the_broker_has_the_number_of_the_kafka_protocol() {
    let error = KrafkaError::broker(ErrorCode::TopicAuthorizationFailed, "no");

    let classified = classify(&error).unwrap();

    assert_eq!(classified.kind, ErrorKind::Rejected);
    assert_eq!(classified.code.as_deref(), Some("29"));
}

#[tokio::test(start_paused = true)]
async fn an_elapsed_limit_is_a_timeout_and_a_foreign_error_is_not_known() {
    let elapsed = tokio::time::timeout(Duration::from_secs(1), std::future::pending::<()>())
        .await
        .unwrap_err();

    assert_eq!(kind_of(&elapsed), Some(ErrorKind::Timeout));
    assert_eq!(kind_of(&fmt::Error), None);
}
