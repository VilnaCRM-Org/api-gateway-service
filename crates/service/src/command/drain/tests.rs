use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::process::ExitCode;
use std::thread::JoinHandle;

use super::{run, status_line};
use crate::cli::DrainArgs;

/// Serves one connection: reads the request and answers with `status`, then returns the request.
fn gateway(status: &'static str) -> (String, JoinHandle<String>) {
    #[expect(
        clippy::disallowed_methods,
        reason = "the test plays the gateway that the command under test calls"
    )]
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let served = std::thread::spawn(move || {
        let (mut stream, _peer) = listener.accept().unwrap();
        let mut buffer = [0_u8; 512];
        let read = stream.read(&mut buffer).unwrap();
        let request = String::from_utf8_lossy(buffer.get(..read).unwrap()).into_owned();
        write!(stream, "{status}\r\ncontent-length: 0\r\n\r\n").unwrap();
        request
    });
    (address, served)
}

fn args(listen: Option<&str>, delay: Option<&str>) -> DrainArgs {
    DrainArgs {
        probe_listen: listen.map(str::to_owned),
        drain_propagation_delay: delay.map(str::to_owned),
    }
}

fn errors(stderr: &[u8]) -> String {
    String::from_utf8(stderr.to_vec()).unwrap()
}

#[test]
fn the_drain_calls_the_drain_endpoint_and_succeeds_on_200() {
    let (address, served) = gateway("HTTP/1.1 200 OK");
    let mut stderr = Vec::new();

    let status = run(&args(Some(&address), Some("1s")), &mut stderr);

    assert_eq!(status, ExitCode::SUCCESS);
    assert_eq!(errors(&stderr), "");
    assert!(
        served
            .join()
            .unwrap()
            .starts_with("GET /internal/drain HTTP/1.1\r\n")
    );
}

#[test]
fn a_refusal_of_the_gateway_fails_the_hook_and_quotes_the_answer() {
    let (address, served) = gateway("HTTP/1.1 403 Forbidden");
    let mut stderr = Vec::new();

    let status = run(&args(Some(&address), Some("1s")), &mut stderr);

    assert_eq!(status, ExitCode::FAILURE);
    assert_eq!(
        errors(&stderr),
        "error: the gateway answered `HTTP/1.1 403 Forbidden`\n"
    );
    drop(served.join());
}

#[test]
fn an_unreachable_gateway_fails_the_hook() {
    let mut stderr = Vec::new();

    let status = run(&args(Some("127.0.0.1:1"), None), &mut stderr);

    assert_eq!(status, ExitCode::FAILURE);
    assert!(errors(&stderr).starts_with("error: the gateway cannot be reached on 127.0.0.1:1\n"));
}

#[test]
fn an_unparsable_probe_address_fails_the_hook() {
    let mut stderr = Vec::new();

    let status = run(&args(Some("nowhere"), None), &mut stderr);

    assert_eq!(status, ExitCode::FAILURE);
    assert_eq!(
        errors(&stderr),
        "error: GATEWAY_PROBE_LISTEN: must be an address such as 0.0.0.0:9092\n"
    );
}

#[test]
fn an_invalid_delay_is_rejected_with_status_2() {
    let mut stderr = Vec::new();

    let zero = run(&args(None, Some("0s")), &mut stderr);
    let text = run(&args(None, Some("soon")), &mut stderr);

    assert_eq!(zero, ExitCode::from(2));
    assert_eq!(text, ExitCode::from(2));
    let written = errors(&stderr);
    assert_eq!(written.lines().count(), 2);
    assert!(
        written
            .lines()
            .all(|line| line.starts_with("error: DRAIN_PROPAGATION_DELAY: "))
    );
}

#[test]
fn the_first_line_of_an_empty_response_is_empty() {
    assert_eq!(status_line(""), "");
    assert_eq!(
        status_line("HTTP/1.1 200 OK\r\nx: y\r\n\r\n"),
        "HTTP/1.1 200 OK"
    );
}
