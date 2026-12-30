//! `service route-register`: replaces the routes of one service on its public host with those of a
//! file, through the management API (Story 16.7, ADR 0036).
//!
//! The route Job of a release runs it. It needs no database, writes no file and prints no token.

use std::process::ExitCode;

use shared_logging::Dependency;

use super::{failure, serve};
use crate::bootstrap::route_register::{
    OPERATION, RELEASE, RegisterError, Registered, RouteFile, register,
};
use crate::cli::RouteRegisterArgs;
use crate::config::{ConfigErrors, RouteRegisterSettings};
use crate::telemetry;

/// Registers the routes and logs what it did.
///
/// The exit status is 0 when every gateway pod confirmed the routes or they were stored before, 2
/// for an invalid variable or route file, one entry `invalid configuration` per problem, and 1 for
/// everything else, the entry `command failed`.
pub fn run(args: &RouteRegisterArgs) -> ExitCode {
    telemetry::init_command();
    let (settings, file) = match inputs(args) {
        Ok(inputs) => inputs,
        Err(errors) => return serve::report(&errors),
    };
    let registered = match carry_out(&settings, &file) {
        Ok(registered) => registered,
        Err(error) => return failure(OPERATION, Dependency::Upstream, &error),
    };
    let done = match registered {
        Registered::Now => "registered the routes",
        Registered::Before => "nothing to change in the routes",
    };
    log_registered(done, settings.service.as_str(), file.host().as_str());
    ExitCode::SUCCESS
}

fn log_registered(done: &'static str, target_service: &str, host: &str) {
    tracing::info!(target_service, host, "{done}");
}

fn inputs(args: &RouteRegisterArgs) -> Result<(RouteRegisterSettings, RouteFile), ConfigErrors> {
    let settings = RouteRegisterSettings::from_args(args)?;
    let file = RouteFile::read(&settings.file, &settings.service)?;
    Ok((settings, file))
}

fn carry_out(
    settings: &RouteRegisterSettings,
    file: &RouteFile,
) -> Result<Registered, RegisterError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(RegisterError::Runtime)?
        .block_on(register(settings, file, RELEASE))
}

#[cfg(test)]
mod tests;
