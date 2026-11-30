//! `service drain`: the preStop hook of the gateway pod (Story 15.2, FR-86).
//!
//! The hook is an `exec` of the service binary itself, so it works in the distroless image. It
//! calls `GET /internal/drain` on the probe listener over loopback; the gateway flips its
//! readiness at once and answers after `DRAIN_PROPAGATION_DELAY`, so that endpoint removal and the
//! deregistration of the load balancer target propagate before the pod gets SIGTERM. The command
//! waits for that answer, a little longer than the delay itself.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use super::healthcheck::gateway_target;
use super::{REJECTED, failure};
use crate::cli::DrainArgs;
use crate::config::{ConfigProblem, drain_propagation_delay};

/// Connect and write timeout of the call.
const TIMEOUT: Duration = Duration::from_secs(2);

/// How much longer than `DRAIN_PROPAGATION_DELAY` the call waits for the answer.
const MARGIN: Duration = Duration::from_secs(5);

/// Why the drain did not complete.
#[derive(Debug, thiserror::Error)]
enum DrainFailure {
    /// `GATEWAY_PROBE_LISTEN` is not a socket address.
    #[error("GATEWAY_PROBE_LISTEN: must be an address such as 0.0.0.0:9092")]
    Address,
    /// The call to the probe listener failed.
    #[error("the gateway cannot be reached on {address}")]
    Unreachable {
        /// The address that was called.
        address: SocketAddr,
        /// What the socket reported.
        #[source]
        source: std::io::Error,
    },
    /// The gateway answered something other than 200.
    #[error("the gateway answered `{0}`")]
    Refused(String),
}

/// The request that starts the drain of the gateway.
const REQUEST: &[u8] =
    b"GET /internal/drain HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n";

/// Sends `GET /internal/drain` and returns the whole response; it ends when the gateway closes the
/// connection, which is after the propagation delay.
#[expect(
    clippy::disallowed_methods,
    reason = "the drain command owns this loopback connection"
)]
fn call(address: SocketAddr, wait: Duration) -> std::io::Result<String> {
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(wait.saturating_add(MARGIN)))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(REQUEST)?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

/// The first line of `response`, which says whether the drain was accepted.
fn status_line(response: &str) -> &str {
    response.lines().next().unwrap_or_default()
}

fn drain(args: &DrainArgs, wait: Duration) -> Result<(), DrainFailure> {
    let address = gateway_target(args.probe_listen.as_deref()).ok_or(DrainFailure::Address)?;
    let response =
        call(address, wait).map_err(|source| DrainFailure::Unreachable { address, source })?;
    let status = status_line(&response);
    if status.starts_with("HTTP/1.1 200") {
        Ok(())
    } else {
        Err(DrainFailure::Refused(status.to_owned()))
    }
}

fn rejected(problem: &ConfigProblem, stderr: &mut dyn std::io::Write) -> ExitCode {
    let _written = writeln!(stderr, "error: {}: {}", problem.variable, problem.reason);
    ExitCode::from(REJECTED)
}

/// Asks the gateway on the probe listener to drain and waits for the answer.
///
/// The address is `--gateway-probe-listen` / `GATEWAY_PROBE_LISTEN` (`0.0.0.0:9092` when absent,
/// with an unspecified host replaced by the loopback address) and the delay is
/// `--drain-propagation-delay` / `DRAIN_PROPAGATION_DELAY`. The exit status is 0 when the gateway
/// answered 200, 2 for an invalid delay and 1 for everything else: an unparsable address, a
/// refused connection, a timeout or any other answer, which is reported as one line
/// `error: <message>` on standard error.
#[must_use]
pub fn run(args: &DrainArgs, stderr: &mut dyn std::io::Write) -> ExitCode {
    match drain_propagation_delay(args.drain_propagation_delay.as_deref()) {
        Err(problem) => rejected(&problem, stderr),
        Ok(wait) => match drain(args, wait) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => failure(&error, stderr),
        },
    }
}

#[cfg(test)]
mod tests;
