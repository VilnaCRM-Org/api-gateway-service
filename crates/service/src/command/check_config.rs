//! `service check-config`: validates the configuration of a run mode without opening a socket or
//! contacting a dependency.

use std::io::Write;
use std::process::ExitCode;

use shared_logging::Dependency;

use crate::cli::{CheckConfigArgs, Mode};
use crate::command::{self, serve};
use crate::config::{Config, ConfigErrors, GatewayConfig, stand_in_for_secrets};
use crate::telemetry;

/// Prints `configuration OK` and returns 0, or writes one entry `invalid configuration` per problem
/// and returns 2. A failed write is the entry `command failed` with status 1.
///
/// `--mode control` (the default) validates the configuration of `serve`; `--mode gateway` the
/// configuration of `gateway`, which has no database settings. A setting that `KUBERNETES_SECRETS`
/// names is not read, so its value is not checked.
pub fn run(args: CheckConfigArgs, stdout: &mut dyn Write) -> ExitCode {
    telemetry::init_command();
    match validate(args) {
        Ok(()) => writeln!(stdout, "configuration OK").map_or_else(
            |error| command::failure("configuration.report", Dependency::FileSystem, &error),
            |()| ExitCode::SUCCESS,
        ),
        Err(errors) => serve::report(&errors),
    }
}

fn validate(mut args: CheckConfigArgs) -> Result<(), ConfigErrors> {
    match args.mode {
        Mode::Control => {
            stand_in_for_secrets(&mut args.gateway.service)?;
            Config::from_args(args.gateway.service).map(|_config| ())
        }
        Mode::Gateway => {
            stand_in_for_secrets(&mut args.gateway)?;
            GatewayConfig::from_args(&args.gateway).map(|_config| ())
        }
    }
}
