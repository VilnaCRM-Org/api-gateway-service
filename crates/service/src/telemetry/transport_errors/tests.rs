use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Request, Response};
use http_body_util::Empty;
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1 as client_http1;
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use redis::{ErrorKind as ValkeyKind, make_extension_error};
use rstest::rstest;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream, duplex};

use super::*;

fn kind_of(error: &(dyn Error + 'static)) -> Option<ErrorKind> {
    classify(error).map(|classified| classified.kind)
}

#[rstest]
#[case::password(ValkeyKind::AuthenticationFailed, ErrorKind::Authentication)]
#[case::settings(ValkeyKind::InvalidClientConfig, ErrorKind::Configuration)]
#[case::answer(ValkeyKind::Parse, ErrorKind::InvalidData)]
#[case::type_of_the_answer(ValkeyKind::UnexpectedReturnType, ErrorKind::InvalidData)]
#[case::input(ValkeyKind::Io, ErrorKind::ConnectionLost)]
#[case::other(ValkeyKind::Client, ErrorKind::Other)]
fn a_failure_of_the_valkey_client_has_a_kind(
    #[case] kind: ValkeyKind,
    #[case] expected: ErrorKind,
) {
    let error = RedisError::from((kind, "failed"));

    assert_eq!(kind_of(&error), Some(expected));
}

#[rstest]
#[case::late(io::ErrorKind::TimedOut, ErrorKind::Timeout)]
#[case::refused(io::ErrorKind::ConnectionRefused, ErrorKind::ConnectionRefused)]
#[case::dropped(io::ErrorKind::BrokenPipe, ErrorKind::ConnectionLost)]
#[case::no_route(io::ErrorKind::HostUnreachable, ErrorKind::Unavailable)]
fn a_connection_to_valkey_fails_like_any_other(
    #[case] kind: io::ErrorKind,
    #[case] expected: ErrorKind,
) {
    let error = RedisError::from(io::Error::from(kind));

    assert_eq!(kind_of(&error), Some(expected));
}

#[test]
fn a_connection_error_that_callers_share_is_classified() {
    let error = RedisError::from(io::Error::from(io::ErrorKind::ConnectionRefused));

    assert_eq!(
        kind_of(&Arc::new(error)),
        Some(ErrorKind::ConnectionRefused)
    );
}

#[test]
fn an_answer_of_valkey_keeps_its_code() {
    let answered = |code: &str| {
        let error = make_extension_error(code.to_owned(), None);
        let classified = classify(&error).unwrap();
        (classified.kind, classified.code)
    };

    assert_eq!(
        answered("NOAUTH"),
        (ErrorKind::Authentication, Some("NOAUTH".to_owned()))
    );
    assert_eq!(
        answered("MISCONF"),
        (ErrorKind::Other, Some("MISCONF".to_owned()))
    );
}

#[test]
fn a_refusal_of_valkey_is_a_rejection() {
    let error = RedisError::from((ValkeyKind::Server(redis::ServerErrorKind::ReadOnly), "no"));

    assert_eq!(kind_of(&error), Some(ErrorKind::Rejected));
}

#[test]
fn a_tls_error_is_named_and_an_unknown_error_is_not() {
    assert_eq!(kind_of(&rustls::Error::DecryptError), Some(ErrorKind::Tls));
    assert_eq!(kind_of(&io::Error::other("other")), None);
}

/// The error of one HTTP/1.1 request to a server that `answer`s with the other end of the stream.
async fn requested<F, Fut>(answer: F) -> hyper::Error
where
    F: FnOnce(DuplexStream) -> Fut,
    Fut: Future<Output = ()>,
{
    let (near, far) = duplex(1024);
    let (mut sender, connection) = client_http1::handshake(TokioIo::new(near)).await.unwrap();
    let request = sender.send_request(Request::new(Empty::<Bytes>::new()));
    let (sent, _connection, ()) = tokio::join!(request, connection, answer(far));
    sent.unwrap_err()
}

#[tokio::test]
async fn an_answer_that_is_no_http_is_invalid_data() {
    let error = requested(async |mut far| {
        let _read = far.read_u8().await;
        far.write_all(b"no http at all\r\n\r\n").await.unwrap();
    })
    .await;

    assert_eq!(kind_of(&error), Some(ErrorKind::InvalidData));
}

#[tokio::test]
async fn a_server_that_goes_away_is_a_lost_connection() {
    let error = requested(async |mut far| {
        let _read = far.read_u8().await;
    })
    .await;

    assert_eq!(kind_of(&error), Some(ErrorKind::ConnectionLost));
}

#[tokio::test]
async fn a_request_whose_connection_is_dropped_is_canceled() {
    let (near, _far) = duplex(1024);
    let (mut sender, connection) = client_http1::handshake(TokioIo::new(near)).await.unwrap();
    let request = sender.send_request(Request::new(Empty::<Bytes>::new()));
    drop(connection);

    assert_eq!(
        kind_of(&request.await.unwrap_err()),
        Some(ErrorKind::Canceled)
    );
}

#[tokio::test(start_paused = true)]
async fn a_client_that_sends_no_headers_is_a_timeout() {
    let (_near, far) = duplex(1024);
    let service = service_fn(async |_request: Request<Incoming>| {
        Ok::<_, Infallible>(Response::new(Empty::<Bytes>::new()))
    });
    let error = server_http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(1))
        .serve_connection(TokioIo::new(far), service)
        .await
        .unwrap_err();

    assert_eq!(kind_of(&error), Some(ErrorKind::Timeout));
}

#[tokio::test]
async fn an_error_of_the_caller_is_left_to_its_cause() {
    let (mut near, far) = duplex(1024);
    near.write_all(b"GET / HTTP/1.1\r\nhost: a\r\n\r\n")
        .await
        .unwrap();
    let service = service_fn(async |_request: Request<Incoming>| {
        Err::<Response<Empty<Bytes>>, _>(io::Error::other("refused"))
    });
    let error = server_http1::Builder::new()
        .serve_connection(TokioIo::new(far), service)
        .await
        .unwrap_err();

    assert_eq!(kind_of(&error), None);
}
