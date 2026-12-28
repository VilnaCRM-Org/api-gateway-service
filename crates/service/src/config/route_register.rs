//! `ROUTE_SERVICE`, `ROUTE_FILE`, `ROUTE_GATEWAY_URL` and `ROUTE_TOKEN_FILE`: what
//! `service route-register` registers and where (Story 16.7, ADR 0036).

use std::path::PathBuf;

use axum::http::Uri;
use iam_domain::ServiceName;

use super::access_log_query::plain_base_url;
use super::{Collector, ConfigErrors, Parsed};
use crate::cli::RouteRegisterArgs;

/// The variable that names the route file; a problem of its content is a problem of this variable.
pub const ROUTE_FILE_VARIABLE: &str = "ROUTE_FILE";

/// The validated settings of `service route-register`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRegisterSettings {
    /// `ROUTE_SERVICE`: the catalogue service whose routes are replaced.
    pub service: ServiceName,
    /// `ROUTE_FILE`: the file that declares the routes.
    pub file: PathBuf,
    /// `ROUTE_GATEWAY_URL`: the base URL of the management API, a plain `http://` URL.
    pub gateway_url: Uri,
    /// `ROUTE_TOKEN_FILE`: the file with the bearer token, read again for every request.
    pub token_file: PathBuf,
}

impl RouteRegisterSettings {
    /// Validates the arguments.
    ///
    /// # Errors
    ///
    /// Every variable that is missing, blank or malformed.
    pub fn from_args(args: &RouteRegisterArgs) -> Result<Self, ConfigErrors> {
        let mut collector = Collector::default();
        let service = required(args.service.as_deref()).and_then(|name| {
            ServiceName::new(name).map_err(|_error| "must be the name of a service".to_owned())
        });
        let service = collector.collect("ROUTE_SERVICE", service);
        let file = collector.collect(ROUTE_FILE_VARIABLE, required(args.file.as_deref()));
        let gateway_url = required(args.gateway_url.as_deref()).and_then(|url| {
            plain_base_url(url).ok_or_else(|| {
                "must be an http:// URL with a host and no path, such as http://iam-control.api-gateway.svc:8081"
                    .to_owned()
            })
        });
        let gateway_url = collector.collect("ROUTE_GATEWAY_URL", gateway_url);
        let token_file =
            collector.collect("ROUTE_TOKEN_FILE", required(args.token_file.as_deref()));
        match (service, file, gateway_url, token_file) {
            (Some(service), Some(file), Some(gateway_url), Some(token_file)) => Ok(Self {
                service,
                file: file.into(),
                gateway_url,
                token_file: token_file.into(),
            }),
            _ => Err(ConfigErrors(collector.problems)),
        }
    }
}

/// The value of a variable that has no default.
fn required(raw: Option<&str>) -> Parsed<&str> {
    raw.filter(|text| !text.trim().is_empty())
        .ok_or_else(|| "is required".to_owned())
}

#[cfg(test)]
mod tests;
