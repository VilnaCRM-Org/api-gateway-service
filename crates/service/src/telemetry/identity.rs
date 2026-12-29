//! Who writes the log. The same file in every Rust service.

use clap::Parser;
use shared_logging::Identity;

/// The one environment that admits the levels `debug` and `trace`.
const DEVELOPMENT: &str = "dev";

/// The modes of the service. A mode that is none of them is not repeated in the log.
const MODES: [&str; 3] = [DEVELOPMENT, "test", "prod"];

/// What a release or an environment is called that nobody named.
const UNKNOWN: &str = "unknown";

/// The name of a service: the last part of the URL of its repository.
#[must_use]
pub fn service_name(repository: &'static str) -> &'static str {
    repository
        .rsplit_once('/')
        .map_or(repository, |(_owner, name)| name)
}

/// The variables that name the build and the place where it runs.
///
/// They are read before the command line of the service, so that an invalid configuration, a usage
/// error and a panic are written by the same name as every other line. A value that cannot be read
/// counts as absent here; the configuration of the service reports it.
#[derive(Debug, Default, PartialEq, Eq, Parser)]
pub struct Origin {
    /// The version of the build.
    #[arg(long, env = "SERVICE_VERSION")]
    pub version: Option<String>,
    /// The source revision of the build, for a build without a version.
    #[arg(long, env = "SERVICE_REVISION")]
    pub revision: Option<String>,
    /// The mode of the service, `prod` when it is unset.
    #[arg(long, env = "APP_ENV")]
    pub app_env: Option<String>,
    /// The name of the deployment; `APP_ENV` when it is unset, because every cluster runs the
    /// service in the mode `prod`.
    #[arg(long, env = "DEPLOYMENT_ENVIRONMENT")]
    pub deployment: Option<String>,
}

impl Origin {
    /// The variables of the process.
    #[must_use]
    pub fn from_environment() -> Self {
        Self::try_parse_from(["service"]).unwrap_or_default()
    }

    /// Whether the levels `debug` and `trace` are admitted.
    #[must_use]
    pub fn is_development(&self) -> bool {
        self.app_env.as_deref() == Some(DEVELOPMENT)
    }

    /// The identity of `service` in this place.
    #[must_use]
    pub fn identity(self, service: &'static str) -> Identity {
        let known = |name: &String| !name.is_empty() && name != UNKNOWN;
        Identity {
            service,
            release: self
                .version
                .filter(known)
                .or(self.revision)
                .filter(known)
                .unwrap_or_else(|| UNKNOWN.to_owned()),
            environment: self
                .deployment
                .filter(known)
                .or(self.app_env)
                .filter(|mode| MODES.contains(&mode.as_str()))
                .unwrap_or_else(|| "prod".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests;
