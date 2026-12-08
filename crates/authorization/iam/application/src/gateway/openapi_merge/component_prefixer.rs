//! The renaming of the components of one service's `OpenAPI` document to `{service}.{Name}`, with
//! every internal reference to them rewritten (ADR 0033, FR-3).

use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use async_graphql::indexmap::IndexMap;
use async_graphql::{Name, Value};
use iam_domain::ServiceName;

/// The members of `components` whose entries are renamed and can be referenced.
const COMPONENT_KINDS: [&str; 9] = [
    "schemas",
    "responses",
    "parameters",
    "examples",
    "requestBodies",
    "headers",
    "links",
    "callbacks",
    "pathItems",
];

/// The member of `components` that is dropped: the merged document declares its own scheme.
const SECURITY_SCHEMES: &str = "securitySchemes";

/// The kind of component a discriminator mapping may name without a reference.
const SCHEMAS: &str = "schemas";

/// The start of an internal reference to a component.
const COMPONENTS_POINTER: &str = "#/components/";

/// The first character of every internal reference.
const INTERNAL: char = '#';

/// A JSON object of the document.
type Object = IndexMap<Name, Value>;

/// The names of the components of a document before prefixing, per kind.
type ComponentNames = BTreeMap<&'static str, BTreeSet<String>>;

/// A service's document with its components prefixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixedDocument {
    /// The document: every component renamed `{service}.{Name}`, every reference to one rewritten
    /// and `components.securitySchemes` dropped.
    pub document: Value,
    /// The references left unchanged because they are not internal (`#...`) or name a component the
    /// document does not have, each once, for the caller to log.
    pub unresolved_references: BTreeSet<String>,
}

/// Prefixes the components of one service's document so that the components of different services
/// never clash in the merged document.
///
/// Every component of every kind (`schemas`, `responses`, `parameters`, `examples`,
/// `requestBodies`, `headers`, `links`, `callbacks`, `pathItems`) is renamed `{service}.{Name}`,
/// which the `OpenAPI` component-name pattern allows, and every `$ref` to it is rewritten at any
/// depth, as is every target of a discriminator `mapping`. Prefixing every name removes every clash
/// without conditional logic. The service's own `securitySchemes` are dropped. A reference into the
/// document outside `components` is left unchanged.
#[derive(Debug, Clone)]
pub struct ComponentPrefixer {
    service: ServiceName,
}

impl ComponentPrefixer {
    /// A prefixer for the documents of `service`.
    #[must_use]
    pub const fn new(service: ServiceName) -> Self {
        Self { service }
    }

    /// The service whose name prefixes the components.
    #[must_use]
    pub const fn service(&self) -> &ServiceName {
        &self.service
    }

    /// Prefixes the components of `document` and rewrites the references to them; a document that
    /// is not an object, or has no component maps, keeps its content.
    #[must_use]
    pub fn prefix(&self, mut document: Value) -> PrefixedDocument {
        let service = self.service.as_str();
        let names = rename_components(service, &mut document);
        let mut rewriter = ReferenceRewriter {
            service,
            names: &names,
            unresolved: BTreeSet::new(),
        };
        rewriter.visit(&mut document);
        PrefixedDocument {
            document,
            unresolved_references: rewriter.unresolved,
        }
    }
}

/// Renames the entries of every component map, drops the security schemes and returns the names
/// the entries had.
fn rename_components(service: &str, document: &mut Value) -> ComponentNames {
    let mut names = ComponentNames::new();
    let Value::Object(root) = document else {
        return names;
    };
    let Some(Value::Object(components)) = root.get_mut("components") else {
        return names;
    };
    components.shift_remove(SECURITY_SCHEMES);
    for kind in COMPONENT_KINDS {
        if let Some(Value::Object(entries)) = components.get_mut(kind) {
            let (renamed, original) = prefix_entries(service, mem::take(entries));
            *entries = renamed;
            names.insert(kind, original);
        }
    }
    names
}

/// The entries renamed `{service}.{Name}` in their order, and the names they had.
fn prefix_entries(service: &str, entries: Object) -> (Object, BTreeSet<String>) {
    let original = entries
        .keys()
        .map(|name| name.as_str().to_owned())
        .collect();
    let renamed = entries
        .into_iter()
        .map(|(name, value)| (Name::new(prefixed(service, name.as_str())), value))
        .collect();
    (renamed, original)
}

/// The name `{service}.{name}`.
fn prefixed(service: &str, name: &str) -> String {
    format!("{service}.{name}")
}

/// What becomes of one reference.
#[derive(Debug, PartialEq, Eq)]
enum Resolution {
    /// It names a component of the document; this is the reference to its new name.
    Prefixed(String),
    /// It points into the document outside `components`, which keeps its shape.
    Elsewhere,
    /// It is not internal or names a component the document does not have.
    Unresolved,
}

/// Rewrites the references of one document to the prefixed names of its components.
struct ReferenceRewriter<'a> {
    service: &'a str,
    names: &'a ComponentNames,
    unresolved: BTreeSet<String>,
}

impl ReferenceRewriter<'_> {
    /// Rewrites the references in `value` and everything below it.
    fn visit(&mut self, value: &mut Value) {
        match value {
            Value::Object(object) => self.visit_object(object),
            Value::List(items) => {
                for item in items {
                    self.visit(item);
                }
            }
            Value::Null
            | Value::Number(_)
            | Value::String(_)
            | Value::Boolean(_)
            | Value::Binary(_)
            | Value::Enum(_) => {}
        }
    }

    /// Rewrites a `$ref` member and a discriminator mapping of `object`, and walks its members.
    fn visit_object(&mut self, object: &mut Object) {
        for (key, member) in object.iter_mut() {
            match (key.as_str(), member) {
                ("$ref", Value::String(reference)) => self.rewrite_reference(reference),
                ("discriminator", Value::Object(discriminator)) => {
                    self.rewrite_mapping(discriminator);
                    self.visit_object(discriminator);
                }
                (_, member) => self.visit(member),
            }
        }
    }

    /// Rewrites the targets of the `mapping` of a discriminator.
    fn rewrite_mapping(&mut self, discriminator: &mut Object) {
        let Some(Value::Object(mapping)) = discriminator.get_mut("mapping") else {
            return;
        };
        for target in mapping.values_mut() {
            if let Value::String(target) = target {
                self.rewrite_mapping_target(target);
            }
        }
    }

    /// A mapping target is a reference, or the bare name of a schema of the document.
    fn rewrite_mapping_target(&mut self, target: &mut String) {
        if target.starts_with(INTERNAL) || target.contains('/') {
            self.rewrite_reference(target);
        } else if self.has_component(SCHEMAS, target) {
            *target = prefixed(self.service, target);
        } else {
            self.unresolved.insert(target.clone());
        }
    }

    /// Rewrites `reference` to the prefixed name, or records it when it cannot be resolved.
    fn rewrite_reference(&mut self, reference: &mut String) {
        match self.resolve(reference) {
            Resolution::Prefixed(rewritten) => *reference = rewritten,
            Resolution::Elsewhere => {}
            Resolution::Unresolved => {
                self.unresolved.insert(reference.clone());
            }
        }
    }

    /// What becomes of `reference`: `#/components/{kind}/{name}` followed by an optional pointer
    /// into the component.
    fn resolve(&self, reference: &str) -> Resolution {
        let Some(pointer) = reference.strip_prefix(COMPONENTS_POINTER) else {
            return if reference.starts_with(INTERNAL) {
                Resolution::Elsewhere
            } else {
                Resolution::Unresolved
            };
        };
        let (kind, tail) = pointer.split_once('/').unwrap_or((pointer, ""));
        let (name, rest) = tail.find('/').map_or((tail, ""), |end| tail.split_at(end));
        if self.has_component(kind, name) {
            Resolution::Prefixed(format!(
                "{COMPONENTS_POINTER}{kind}/{}{rest}",
                prefixed(self.service, name)
            ))
        } else {
            Resolution::Unresolved
        }
    }

    /// Whether the document has a component `name` of `kind`.
    fn has_component(&self, kind: &str, name: &str) -> bool {
        self.names
            .get(kind)
            .is_some_and(|names| names.contains(name))
    }
}

#[cfg(test)]
mod tests;
