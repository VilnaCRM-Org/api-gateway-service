//! The components of a service document that its included operations reach (ADR 0033): the merged
//! document is served anonymously, so it discloses no component of an operation it leaves out.

use std::collections::{BTreeMap, BTreeSet};

use async_graphql::indexmap::IndexMap;
use async_graphql::{Name, Value};

/// The component kinds the merged document keeps. `callbacks` and `pathItems` can describe whole
/// operations, so they are dropped with every unknown kind.
const KEPT_KINDS: [&str; 7] = [
    "schemas",
    "responses",
    "parameters",
    "examples",
    "requestBodies",
    "headers",
    "links",
];

/// The start of an internal reference to a component.
const COMPONENTS_POINTER: &str = "#/components/";

/// The kind of component a discriminator mapping may name without a reference.
const SCHEMAS: &str = "schemas";

/// A JSON object of the document.
type Object = IndexMap<Name, Value>;

/// The names of the reached components, per kind.
type Reached = BTreeMap<String, BTreeSet<String>>;

/// The entries of the kept kinds of `components` that `roots` reach through `$ref` members and
/// discriminator mappings, transitively through the reached components; the kinds and entries keep
/// their order and a kind without a reached entry is absent.
pub(super) fn reachable_components<'v, R>(components: Object, roots: R) -> Object
where
    R: IntoIterator<Item = &'v Value>,
{
    let mut walk = Walk {
        components: &components,
        reached: Reached::new(),
        pending: Vec::new(),
    };
    for root in roots {
        walk.visit(root);
    }
    walk.drain();
    let reached = walk.reached;
    components
        .into_iter()
        .filter_map(|(kind, entries)| reached_entries(&reached, kind, entries))
        .collect()
}

/// The reached entries of the component map `entries` of `kind`, or `None` when none is reached.
fn reached_entries(reached: &Reached, kind: Name, entries: Value) -> Option<(Name, Value)> {
    let names = reached.get(kind.as_str())?;
    let Value::Object(entries) = entries else {
        return None;
    };
    let kept: Object = entries
        .into_iter()
        .filter(|(name, _)| names.contains(name.as_str()))
        .collect();
    (!kept.is_empty()).then(|| (kind, Value::Object(kept)))
}

/// The kind and name of the component an internal reference points into.
fn component_of(reference: &str) -> Option<(&str, &str)> {
    let pointer = reference.strip_prefix(COMPONENTS_POINTER)?;
    let (kind, tail) = pointer.split_once('/')?;
    let name = tail.split_once('/').map_or(tail, |(name, _)| name);
    Some((kind, name))
}

/// The walk over the references of the included operations and of the components they reach.
struct Walk<'a> {
    components: &'a Object,
    reached: Reached,
    pending: Vec<&'a Value>,
}

impl<'a> Walk<'a> {
    /// Visits the reached components until none is left; each is visited once, so a cycle ends.
    fn drain(&mut self) {
        while let Some(component) = self.pending.pop() {
            self.visit(component);
        }
    }

    /// Marks the references in `value` and everything below it.
    fn visit(&mut self, value: &Value) {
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

    /// Marks a `$ref` member and the targets of a discriminator mapping of `object`, and walks its
    /// members.
    fn visit_object(&mut self, object: &Object) {
        for (key, member) in object {
            match (key.as_str(), member) {
                ("$ref", Value::String(reference)) => self.reference(reference),
                ("discriminator", Value::Object(discriminator)) => self.mapping(discriminator),
                _ => {}
            }
            self.visit(member);
        }
    }

    /// Marks the targets of the `mapping` of a discriminator: a reference, or the bare name of a
    /// schema.
    fn mapping(&mut self, discriminator: &Object) {
        let Some(Value::Object(mapping)) = discriminator.get("mapping") else {
            return;
        };
        for target in mapping.values() {
            if let Value::String(target) = target {
                let (kind, name) = component_of(target).unwrap_or((SCHEMAS, target));
                self.reach(kind, name);
            }
        }
    }

    /// Marks the component a reference points into, when it is a component of the document.
    fn reference(&mut self, reference: &str) {
        if let Some((kind, name)) = component_of(reference) {
            self.reach(kind, name);
        }
    }

    /// Marks the component `name` of `kind` reached and queues it for a visit, once, when its kind
    /// is kept and the document has it.
    fn reach(&mut self, kind: &str, name: &str) {
        if !KEPT_KINDS.contains(&kind) {
            return;
        }
        let components: &'a Object = self.components;
        let Some(Value::Object(entries)) = components.get(kind) else {
            return;
        };
        let Some(component) = entries.get(name) else {
            return;
        };
        if self
            .reached
            .entry(kind.to_owned())
            .or_default()
            .insert(name.to_owned())
        {
            self.pending.push(component);
        }
    }
}
