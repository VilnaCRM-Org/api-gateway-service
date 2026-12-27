//! The file that declares the routes of one service on one public host.
//!
//! A route has the form of `PUT /api/route-configurations/{host}`. It may name its upstream with
//! `upstream` and its rate policies with `ratePolicies` in place of the identifiers, which differ in
//! each environment. The file holds no address: an upstream comes from an administrator.

use std::path::Path;

use iam_application::http::route_configuration::dto::RouteDeclarationDto;
use iam_domain::{RouteHost, ServiceName};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::RegisterError;
use super::management_api::Entry;
use crate::config::{ConfigErrors, ROUTE_FILE_VARIABLE};

/// What stands for the identifier of an upstream until its name is looked up.
const UNRESOLVED: &str = "00000000-0000-0000-0000-000000000000";

/// The JSON of the file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    host: String,
    routes: Vec<Map<String, Value>>,
}

/// A route and the names it uses.
#[derive(Debug)]
struct NamedRoute {
    route: RouteDeclarationDto,
    upstream: Option<String>,
    rate_policies: Option<Vec<String>>,
}

/// The routes of one service on one host.
#[derive(Debug)]
pub struct RouteFile {
    host: RouteHost,
    routes: Vec<NamedRoute>,
}

impl RouteFile {
    /// Reads the routes of `service`.
    ///
    /// # Errors
    ///
    /// A problem of `ROUTE_FILE`: the file cannot be read, has another form or an unknown field, or
    /// holds a route of another service.
    pub fn read(path: &Path, service: &ServiceName) -> Result<Self, ConfigErrors> {
        std::fs::read_to_string(path)
            .map_err(|error| format!("cannot be read: {error}"))
            .and_then(|text| Self::parse(&text, service))
            .map_err(|reason| ConfigErrors::of(ROUTE_FILE_VARIABLE, reason))
    }

    pub(super) fn parse(text: &str, service: &ServiceName) -> Result<Self, String> {
        let envelope: Envelope =
            serde_json::from_str(text).map_err(|error| format!("is no route file: {error}"))?;
        let host = RouteHost::new(&envelope.host).map_err(|error| format!("host: {error}"))?;
        let routes = envelope
            .routes
            .into_iter()
            .enumerate()
            .map(|(index, route)| {
                NamedRoute::parse(route, service)
                    .map_err(|reason| format!("routes[{index}]: {reason}"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { host, routes })
    }

    /// The public host.
    #[must_use]
    pub const fn host(&self) -> &RouteHost {
        &self.host
    }

    pub(super) fn names_upstreams(&self) -> bool {
        self.routes.iter().any(|route| route.upstream.is_some())
    }

    pub(super) fn names_rate_policies(&self) -> bool {
        self.routes
            .iter()
            .any(|route| route.rate_policies.is_some())
    }

    /// The routes in the form of the API, with the identifiers of the entries that they name.
    pub(super) fn resolved(
        &self,
        upstreams: &[Entry],
        rate_policies: &[Entry],
    ) -> Result<Vec<RouteDeclarationDto>, RegisterError> {
        self.routes
            .iter()
            .map(|named| named.resolved(upstreams, rate_policies))
            .collect()
    }
}

impl NamedRoute {
    fn parse(mut fields: Map<String, Value>, service: &ServiceName) -> Result<Self, String> {
        let upstream = named(&mut fields, "upstream", "upstreamId", json!(UNRESOLVED))?;
        let rate_policies = named(&mut fields, "ratePolicies", "ratePolicyIds", json!([]))?;
        let route: RouteDeclarationDto =
            serde_json::from_value(Value::Object(fields)).map_err(|error| error.to_string())?;
        if route.service != service.as_str() {
            return Err(format!("the service is not {service}"));
        }
        if route.clone().into_draft().is_err() {
            return Err("upstreamId or ratePolicyIds holds no UUID".to_owned());
        }
        Ok(Self {
            route,
            upstream,
            rate_policies,
        })
    }

    fn resolved(
        &self,
        upstreams: &[Entry],
        rate_policies: &[Entry],
    ) -> Result<RouteDeclarationDto, RegisterError> {
        let mut route = self.route.clone();
        if let Some(name) = &self.upstream {
            route.upstream_id = id_of(upstreams, name).ok_or_else(|| {
                let service = &route.service;
                RegisterError::UnknownName(format!("upstream {name:?} of the service {service}"))
            })?;
        }
        if let Some(names) = &self.rate_policies {
            route.rate_policy_ids = names
                .iter()
                .map(|name| {
                    id_of(rate_policies, name)
                        .ok_or_else(|| RegisterError::UnknownName(format!("rate policy {name:?}")))
                })
                .collect::<Result<_, _>>()?;
        }
        Ok(route)
    }
}

/// Takes the field `name` out of a route and puts `stand_in` where the identifiers go.
fn named<T: DeserializeOwned>(
    fields: &mut Map<String, Value>,
    name: &str,
    id_field: &str,
    stand_in: Value,
) -> Result<Option<T>, String> {
    let Some(value) = fields.remove(name) else {
        return Ok(None);
    };
    if fields.insert(id_field.to_owned(), stand_in).is_some() {
        return Err(format!("{name} and {id_field} exclude each other"));
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|error| format!("{name}: {error}"))
}

fn id_of(entries: &[Entry], name: &str) -> Option<String> {
    entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.id.clone())
}

#[cfg(test)]
mod tests;
