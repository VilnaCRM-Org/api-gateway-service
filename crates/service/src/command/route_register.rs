//! `service route-register`: replaces the routes of one service on its public host with those of a
//! file, through the management API (Story 16.7, ADR 0036).
//!
//! The route Job of a release runs it. It needs no database, writes no file and prints no token.

use std::io::Write;
use std::process::ExitCode;

use super::{REJECTED, failure};
use crate::bootstrap::route_register::{RELEASE, RegisterError, Registered, RouteFile, register};
use crate::cli::RouteRegisterArgs;
use crate::config::{ConfigErrors, RouteRegisterSettings};

/// Registers the routes and prints what it did as one line.
///
/// The exit status is 0 when every gateway pod confirmed the routes or they were stored before, 2
/// for an invalid variable or route file, reported as one line per problem, and 1 for everything
/// else, reported as `error: <message>`.
#[must_use]
pub fn run(args: &RouteRegisterArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let (settings, file) = match inputs(args) {
        Ok(inputs) => inputs,
        Err(errors) => return rejected(&errors, stderr),
    };
    let registered = match carry_out(&settings, &file) {
        Ok(registered) => registered,
        Err(error) => return failure(&error, stderr),
    };
    let done = match registered {
        Registered::Now => "registered the routes",
        Registered::Before => "nothing to change in the routes",
    };
    let (service, host) = (&settings.service, file.host());
    // The routes are registered whether or not somebody reads the line.
    let _written = writeln!(stdout, "{done} of {service} on {host}");
    ExitCode::SUCCESS
}

fn inputs(args: &RouteRegisterArgs) -> Result<(RouteRegisterSettings, RouteFile), ConfigErrors> {
    let settings = RouteRegisterSettings::from_args(args)?;
    let file = RouteFile::read(&settings.file, &settings.service)?;
    Ok((settings, file))
}

fn rejected(errors: &ConfigErrors, stderr: &mut dyn Write) -> ExitCode {
    for problem in errors.problems() {
        let _written = writeln!(stderr, "{}: {}", problem.variable, problem.reason);
    }
    ExitCode::from(REJECTED)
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
