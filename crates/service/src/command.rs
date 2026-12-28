//! The commands of the service binary and the dispatch from the parsed command line to them.
//!
//! This module and its children are the only code of the crate that writes to standard output or
//! standard error.

use std::convert::Infallible;
use std::io::Write;
use std::process::ExitCode;

use iam_infrastructure::KubernetesSettings;

use crate::bootstrap::cluster_secrets::{STARTING_POD, resolve};
use crate::cli::{Command, GatewayArgs, ServeArgs};
use crate::config::{Config, ConfigErrors, GatewayConfig, SecretSettings};
use crate::graphql::schema;
use crate::openapi;

pub mod check_config;
mod database;
pub mod drain;
pub mod export;
pub mod gateway;
pub mod healthcheck;
pub mod iam_bootstrap;
pub mod migrate;
pub mod route_register;
pub mod serve;

/// Exit status of a command that failed while running.
const FAILURE: u8 = 1;

/// Exit status of a command that was rejected: an invalid configuration or a usage error.
pub(crate) const REJECTED: u8 = 2;

/// Runs the parsed command and returns its exit status.
pub fn run(command: Command, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    match command {
        Command::CheckConfig(args) => check_config::run(args, stdout, stderr),
        Command::Serve(args) => start_service(args),
        Command::Gateway(args) => start_gateway(args),
        Command::Migrate(args) => migrate::run(args, stdout, stderr),
        Command::OpenapiExport(args) => export::run(openapi::yaml, &args, stdout, stderr),
        Command::GraphqlExport(args) => {
            export::run(|| Ok::<_, Infallible>(schema::sdl()), &args, stdout, stderr)
        }
        Command::Healthcheck(args) => healthcheck::run(&args),
        Command::Drain(args) => drain::run(&args, stderr),
        Command::IamBootstrap(args) => iam_bootstrap::run(args, stdout, stderr),
        Command::RouteRegister(args) => route_register::run(&args, stdout, stderr),
    }
}

/// Prints what clap reports for an unparsable command line and returns its exit status.
///
/// Help and version requests are not failures: clap prints them to standard output and the status
/// is 0. Everything else goes to standard error with status 2.
pub fn usage_error(
    error: &clap::Error,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let rendered = error.render();
    let written = if error.use_stderr() {
        write!(stderr, "{rendered}")
    } else {
        write!(stdout, "{rendered}")
    };
    written.map_or_else(
        |write_error| failure(&write_error, stderr),
        |()| ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(REJECTED)),
    )
}

/// Reports a failure of a command as one line `error: <message>` on standard error.
pub(crate) fn failure(error: &dyn std::error::Error, stderr: &mut dyn Write) -> ExitCode {
    let _written = writeln!(stderr, "error: {error}");
    ExitCode::from(FAILURE)
}

/// `args` with the settings that they take from Secrets of the cluster.
fn with_secrets<A: SecretSettings>(mut args: A) -> Result<A, ConfigErrors> {
    resolve(&mut args, &KubernetesSettings::in_cluster(), STARTING_POD)?;
    Ok(args)
}

/// Starts the service, or reports the invalid configuration as JSON log entries.
fn start_service(args: ServeArgs) -> ExitCode {
    match with_secrets(args).and_then(Config::from_args) {
        Ok(config) => serve::run(&config),
        Err(errors) => serve::reject(&errors),
    }
}

/// Starts the gateway, or reports the invalid configuration as JSON log entries.
fn start_gateway(args: GatewayArgs) -> ExitCode {
    match with_secrets(args).and_then(|args| GatewayConfig::from_args(&args)) {
        Ok(config) => gateway::run(&config),
        Err(errors) => serve::reject(&errors),
    }
}
