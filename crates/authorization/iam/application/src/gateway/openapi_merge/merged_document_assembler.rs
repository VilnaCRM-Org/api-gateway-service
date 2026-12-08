//! The assembly of the merged `OpenAPI` document of one docs host from the documents of the services
//! the gateway routes to (ADR 0033, FR-1, FR-3).

use std::collections::{BTreeMap, BTreeSet};

use async_graphql::indexmap::IndexMap;
use async_graphql::{Name, Value};
use iam_domain::{HttpMethod, RouteHost, ServiceName};

use self::reachable_components::reachable_components;
use super::component_prefixer::ComponentPrefixer;
use super::schema_normalizer::SchemaNormalizer;

mod reachable_components;

/// The `OpenAPI` version the merged document declares.
const OPENAPI_VERSION: &str = "3.1.0";

/// The version of the merged document in its `info`.
const DOCUMENT_VERSION: &str = "1.0.0";

/// The name of the one security scheme of the merged document.
const BEARER_AUTH: &str = "bearerAuth";

/// The members of a path item that hold an operation, with the method the gateway routes them by.
/// `trace` is absent: the gateway routes no `TRACE` request, so no route covers one.
const OPERATION_METHODS: [(&str, HttpMethod); 7] = [
    ("get", HttpMethod::Get),
    ("head", HttpMethod::Head),
    ("post", HttpMethod::Post),
    ("put", HttpMethod::Put),
    ("patch", HttpMethod::Patch),
    ("delete", HttpMethod::Delete),
    ("options", HttpMethod::Options),
];

/// The start of a reference to a reusable path item.
const PATH_ITEMS_POINTER: &str = "#/components/pathItems/";

/// A JSON object of the document.
type Object = IndexMap<Name, Value>;

/// How a route of the docs host exposes an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationAccess {
    /// The route is anonymous: the operation carries `security: []`.
    Anonymous,
    /// The route requires a bearer token: the operation carries `[{bearerAuth: []}]`.
    Authenticated,
}

/// Whether a route of the docs host exposes an operation of a service, matched with the same table
/// the gateway routes with.
pub trait RouteCoverage {
    /// How a route of `service` on the docs host exposes `method` on the path template `path`, or
    /// `None` when no route of that service covers it.
    fn access(
        &self,
        service: &ServiceName,
        method: HttpMethod,
        path: &str,
    ) -> Option<OperationAccess>;
}

impl<F> RouteCoverage for F
where
    F: Fn(&ServiceName, HttpMethod, &str) -> Option<OperationAccess>,
{
    fn access(
        &self,
        service: &ServiceName,
        method: HttpMethod,
        path: &str,
    ) -> Option<OperationAccess> {
        self(service, method, path)
    }
}

/// The active `OpenAPI` document of one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDocument {
    /// The service the document describes.
    pub service: ServiceName,
    /// The document as the service published it.
    pub document: Value,
}

/// The merged document of one docs host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedDocument {
    /// The `OpenAPI` 3.1 document.
    pub document: Value,
    /// The references each included service left unresolved, for the caller to log; services
    /// without one are absent.
    pub unresolved_references: BTreeMap<ServiceName, BTreeSet<String>>,
}

/// Assembles the merged `OpenAPI` document of one docs host.
///
/// Each service document is normalised to 3.1 and has its components prefixed. An operation is
/// included when the route coverage says a route of its service on the host exposes it; a path item
/// given as a local `$ref` to `#/components/pathItems/{name}` is resolved first, and a reference
/// that cannot be resolved leaves out the operations it stood for and is reported with the
/// service's unresolved references; a service without an included operation contributes nothing. Each included operation carries only its
/// service's tag and the security of its route, and inherits the parameters of its path item; the
/// services' own `info`, `servers`, `tags`, `security` and security schemes are dropped for the
/// host's own. Operations of different services on the same path share one path item; when two
/// services document the same method on the same path, the first service keeps it. An included
/// operation loses its own `servers` and `callbacks`. A service
/// contributes only the components its included operations reach, transitively, of the kinds
/// `schemas`, `responses`, `parameters`, `examples`, `requestBodies`, `headers` and `links`; its
/// `callbacks`, `pathItems` (resolved into the paths that name them) and unknown kinds, which could describe operations no route exposes, are
/// dropped, as is a root `webhooks`. The services are taken in the order given, so the document is
/// deterministic for a deterministic input.
#[derive(Debug, Clone)]
pub struct MergedDocumentAssembler {
    host: RouteHost,
}

impl MergedDocumentAssembler {
    /// An assembler for the docs host `host`.
    #[must_use]
    pub const fn new(host: RouteHost) -> Self {
        Self { host }
    }

    /// The docs host the document describes.
    #[must_use]
    pub const fn host(&self) -> &RouteHost {
        &self.host
    }

    /// The merged document of the operations of `services` that `coverage` says the host exposes.
    #[must_use]
    pub fn assemble<S, C>(&self, services: S, coverage: &C) -> MergedDocument
    where
        S: IntoIterator<Item = ServiceDocument>,
        C: RouteCoverage + ?Sized,
    {
        let mut parts = Parts::default();
        for service in services {
            parts.add(service, coverage);
        }
        let unresolved_references = std::mem::take(&mut parts.unresolved_references);
        MergedDocument {
            document: parts.into_document(self.host.as_str()),
            unresolved_references,
        }
    }
}

/// The members of the merged document gathered so far.
#[derive(Default)]
struct Parts {
    tags: Vec<Value>,
    paths: IndexMap<Name, Object>,
    components: IndexMap<Name, Object>,
    unresolved_references: BTreeMap<ServiceName, BTreeSet<String>>,
}

impl Parts {
    /// Adds the covered operations of one service, its tag and its components.
    fn add<C>(&mut self, service: ServiceDocument, coverage: &C)
    where
        C: RouteCoverage + ?Sized,
    {
        let ServiceDocument { service, document } = service;
        let prefixed =
            ComponentPrefixer::new(service.clone()).prefix(SchemaNormalizer::normalize(document));
        let Value::Object(mut root) = prefixed.document else {
            return;
        };
        let mut unresolved = prefixed.unresolved_references;
        let mut dropped = BTreeSet::new();
        let operations = covered_operations(
            &service,
            root.shift_remove("paths"),
            &PathItems(path_items(&root)),
            coverage,
            &mut dropped,
        );
        if operations.is_empty() {
            if !dropped.is_empty() {
                self.unresolved_references.insert(service, dropped);
            }
            return;
        }
        unresolved.extend(dropped);
        let included: Vec<(Name, Name, Value)> = operations
            .into_iter()
            .filter(|(path, method, _)| !self.has_operation(path, method))
            .collect();
        if let Some(Value::Object(components)) = root.shift_remove("components") {
            self.add_components(reachable_components(
                components,
                included.iter().map(|(_, _, operation)| operation),
            ));
        }
        for (path, method, operation) in included {
            self.paths
                .entry(path)
                .or_default()
                .insert(method, operation);
        }
        self.tags.push(object([("name", text(service.as_str()))]));
        if !unresolved.is_empty() {
            self.unresolved_references.insert(service, unresolved);
        }
    }

    /// Whether an earlier service already documents `method` on `path`.
    fn has_operation(&self, path: &Name, method: &Name) -> bool {
        self.paths
            .get(path)
            .is_some_and(|item| item.contains_key(method))
    }

    /// Adds the entries of each component map; a member that is not a map is dropped.
    fn add_components(&mut self, components: Object) {
        for (kind, entries) in components {
            if let Value::Object(entries) = entries {
                self.components.entry(kind).or_default().extend(entries);
            }
        }
    }

    /// The merged document of the host.
    fn into_document(self, host: &str) -> Value {
        let mut components: Object = self
            .components
            .into_iter()
            .map(|(kind, entries)| (kind, Value::Object(entries)))
            .collect();
        components.insert(Name::new("securitySchemes"), security_schemes());
        let paths = self
            .paths
            .into_iter()
            .map(|(path, item)| (path, Value::Object(item)))
            .collect();
        object([
            ("openapi", text(OPENAPI_VERSION)),
            (
                "info",
                object([("title", text(host)), ("version", text(DOCUMENT_VERSION))]),
            ),
            (
                "servers",
                Value::List(vec![object([("url", text(&format!("https://{host}")))])]),
            ),
            ("tags", Value::List(self.tags)),
            ("paths", Value::Object(paths)),
            ("components", Value::Object(components)),
        ])
    }
}

/// The reusable path items of a service document, `components.pathItems`, by their prefixed name.
struct PathItems<'a>(Option<&'a Object>);

/// The `components.pathItems` of a service document.
fn path_items(root: &Object) -> Option<&Object> {
    match root.get("components") {
        Some(Value::Object(components)) => match components.get("pathItems") {
            Some(Value::Object(items)) => Some(items),
            _ => None,
        },
        _ => None,
    }
}

impl PathItems<'_> {
    /// The path item with its local `$ref` to `#/components/pathItems/{name}` resolved, through
    /// as many references as the path items chain; a sibling member of the reference overrides the
    /// member of the target. A reference that leads nowhere, because it is external, names no path
    /// item or runs in a circle, is recorded in `dropped` and the path item keeps only its other
    /// members.
    fn resolve(&self, mut item: Object, dropped: &mut BTreeSet<String>) -> Object {
        let mut followed = BTreeSet::new();
        while let Some(Value::String(reference)) = item.shift_remove("$ref") {
            let target = reference
                .strip_prefix(PATH_ITEMS_POINTER)
                .and_then(|name| self.0?.get(name));
            let Some(Value::Object(target)) = target.filter(|_| followed.insert(reference.clone()))
            else {
                dropped.insert(reference);
                break;
            };
            let mut resolved = target.clone();
            resolved.extend(item);
            item = resolved;
        }
        item
    }
}

/// The covered operations of a service's `paths`, as path, method member and completed operation;
/// the references of the path items that cannot be resolved are added to `dropped`.
fn covered_operations<C>(
    service: &ServiceName,
    paths: Option<Value>,
    path_items: &PathItems<'_>,
    coverage: &C,
    dropped: &mut BTreeSet<String>,
) -> Vec<(Name, Name, Value)>
where
    C: RouteCoverage + ?Sized,
{
    let Some(Value::Object(paths)) = paths else {
        return Vec::new();
    };
    paths
        .into_iter()
        .flat_map(|(path, item)| {
            let Value::Object(item) = item else {
                return Vec::new();
            };
            let item = path_items.resolve(item, dropped);
            covered_path_operations(service, &path, item, coverage)
        })
        .collect()
}

/// The covered operations of one path item, each with the parameters of the path item.
fn covered_path_operations<C>(
    service: &ServiceName,
    path: &Name,
    mut item: Object,
    coverage: &C,
) -> Vec<(Name, Name, Value)>
where
    C: RouteCoverage + ?Sized,
{
    let shared = match item.shift_remove("parameters") {
        Some(Value::List(parameters)) => parameters,
        _ => Vec::new(),
    };
    item.into_iter()
        .filter_map(|(key, operation)| {
            let method = operation_method(key.as_str())?;
            let access = coverage.access(service, method, path.as_str())?;
            let Value::Object(operation) = operation else {
                return None;
            };
            let operation = complete_operation(service, operation, &shared, access);
            Some((path.clone(), key, Value::Object(operation)))
        })
        .collect()
}

/// The method of the path-item member `key`, when it holds an operation.
fn operation_method(key: &str) -> Option<HttpMethod> {
    OPERATION_METHODS
        .iter()
        .find(|(member, _)| *member == key)
        .map(|&(_, method)| method)
}

/// The operation with the shared parameters, its service's tag and its route's security, and
/// without its own servers and callbacks: a callback describes operations no route of the host
/// exposes, and may reference the dropped `components.callbacks`.
fn complete_operation(
    service: &ServiceName,
    mut operation: Object,
    shared: &[Value],
    access: OperationAccess,
) -> Object {
    operation.shift_remove("servers");
    operation.shift_remove("callbacks");
    match operation.get_mut("parameters") {
        Some(Value::List(own)) => *own = with_shared_parameters(shared, std::mem::take(own)),
        _ if !shared.is_empty() => {
            operation.insert(Name::new("parameters"), Value::List(shared.to_vec()));
        }
        _ => {}
    }
    operation.insert(Name::new("tags"), Value::List(vec![text(service.as_str())]));
    operation.insert(Name::new("security"), security(access));
    operation
}

/// The shared parameters the operation does not override, followed by its own.
fn with_shared_parameters(shared: &[Value], own: Vec<Value>) -> Vec<Value> {
    let mut parameters: Vec<Value> = shared
        .iter()
        .filter(|parameter| {
            parameter_key(parameter)
                .is_none_or(|key| !own.iter().any(|other| parameter_key(other) == Some(key)))
        })
        .cloned()
        .collect();
    parameters.extend(own);
    parameters
}

/// The `name` and `in` that identify an inline parameter; `None` for a reference.
fn parameter_key(parameter: &Value) -> Option<(&str, &str)> {
    let Value::Object(members) = parameter else {
        return None;
    };
    match (members.get("name"), members.get("in")) {
        (Some(Value::String(name)), Some(Value::String(location))) => {
            Some((name.as_str(), location.as_str()))
        }
        _ => None,
    }
}

/// The `security` of an operation behind a route with `access`.
fn security(access: OperationAccess) -> Value {
    match access {
        OperationAccess::Anonymous => Value::List(Vec::new()),
        OperationAccess::Authenticated => {
            Value::List(vec![object([(BEARER_AUTH, Value::List(Vec::new()))])])
        }
    }
}

/// The one security scheme of the merged document.
fn security_schemes() -> Value {
    object([(
        BEARER_AUTH,
        object([
            ("type", text("http")),
            ("scheme", text("bearer")),
            ("bearerFormat", text("JWT")),
        ]),
    )])
}

/// A JSON object of `members`, in their order.
fn object<const N: usize>(members: [(&str, Value); N]) -> Value {
    Value::Object(
        members
            .into_iter()
            .map(|(name, value)| (Name::new(name), value))
            .collect(),
    )
}

/// A JSON string.
fn text(value: &str) -> Value {
    Value::String(value.to_owned())
}

#[cfg(test)]
mod tests;
