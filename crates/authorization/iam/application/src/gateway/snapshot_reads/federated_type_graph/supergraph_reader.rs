//! Reads the parts of a [`super::FederatedTypeGraph`] out of supergraph SDL (`join` v0.3).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_graphql::Name;
use async_graphql::Value;
use async_graphql::parser::Positioned;
use async_graphql::parser::types::{
    ConstDirective, EnumValueDefinition, FieldDefinition, InputValueDefinition, TypeDefinition,
    TypeKind, TypeSystemDefinition,
};
use iam_domain::{
    GqlName, GraphQlCoordinate, GraphQlField, GraphQlTypeGraph, InvalidSpec, PermissionFlags,
    ServiceName,
};

use super::{FederatedArgument, FederatedField};
use crate::graphql::schema_parser::{graph_name, malformed, named_type, parse_within_nesting};

/// The enum whose values are the subgraphs of the supergraph.
const GRAPH_ENUM: &str = "join__Graph";

/// The directive that gives a value of [`GRAPH_ENUM`] its subgraph name.
const GRAPH_DIRECTIVE: &str = "join__graph";

/// The directive that names a subgraph defining a type.
const TYPE_DIRECTIVE: &str = "join__type";

/// The directive that names a subgraph defining a field.
const FIELD_DIRECTIVE: &str = "join__field";

/// The arguments of [`FIELD_DIRECTIVE`] that mark a graph that does not resolve the field.
const NOT_RESOLVED_HERE: [&str; 2] = ["external", "usedOverridden"];

/// The arguments of [`FIELD_DIRECTIVE`] that make the router plan a field across graphs: a field
/// that needs fields of another graph, provides or overrides fields of another graph, or that a
/// graph declares without resolving it.
const FEDERATION_HINTS: [&str; 6] = [
    "requires",
    "provides",
    "external",
    "override",
    "overrideLabel",
    "usedOverridden",
];

/// A shared list of subgraphs in name order.
type Owners = Arc<[ServiceName]>;

/// The fields, the implemented interfaces and the union members of a type definition.
type Members<'a> = (
    &'a [Positioned<FieldDefinition>],
    &'a [Positioned<Name>],
    &'a [Positioned<Name>],
);

/// What [`read`] finds in a supergraph.
#[derive(Debug)]
pub(super) struct SupergraphParts {
    pub(super) types: GraphQlTypeGraph,
    pub(super) fields: HashMap<GraphQlCoordinate, FederatedField>,
    pub(super) type_owners: HashMap<GqlName, Owners>,
    pub(super) subgraphs: Vec<ServiceName>,
}

/// Reads the types, fields, possible types and owners of the supergraph SDL `sdl`.
pub(super) fn read(sdl: &str) -> Result<SupergraphParts, InvalidSpec> {
    let document = parse_within_nesting(sdl)?;
    let types: Vec<&Positioned<TypeDefinition>> = document
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            TypeSystemDefinition::Type(type_definition) => Some(type_definition),
            TypeSystemDefinition::Schema(_) | TypeSystemDefinition::Directive(_) => None,
        })
        .collect();
    let graphs = Graphs::of(&types)?;
    let mut reader = Reader::new(&graphs);
    for definition in types {
        reader.add_type(definition)?;
    }
    reader.finish()
}

/// The subgraph of each value of [`GRAPH_ENUM`].
struct Graphs {
    by_value: HashMap<String, ServiceName>,
}

impl Graphs {
    fn of(types: &[&Positioned<TypeDefinition>]) -> Result<Self, InvalidSpec> {
        let values = types
            .iter()
            .filter(|definition| definition.node.name.node.as_str() == GRAPH_ENUM)
            .filter_map(|definition| {
                if let TypeKind::Enum(graphs) = &definition.node.kind {
                    Some(&graphs.values)
                } else {
                    None
                }
            })
            .flatten();
        let mut by_value = HashMap::new();
        for value in values {
            by_value.insert(value.node.value.node.to_string(), subgraph_of(value)?);
        }
        Ok(Self { by_value })
    }

    /// Every subgraph, in name order.
    fn subgraphs(&self) -> Vec<ServiceName> {
        let names: BTreeSet<&ServiceName> = self.by_value.values().collect();
        names.into_iter().cloned().collect()
    }

    /// The subgraph that the `graph` argument of `directive` names; `None` without the argument.
    fn graph_of(
        &self,
        directive: &Positioned<ConstDirective>,
    ) -> Result<Option<ServiceName>, InvalidSpec> {
        let Some(argument) = directive.node.get_argument("graph") else {
            return Ok(None);
        };
        let known = if let Value::Enum(value) = &argument.node {
            self.by_value.get(value.as_str())
        } else {
            None
        };
        known.cloned().map(Some).ok_or_else(|| {
            malformed(
                format!("The graph {} is no value of {GRAPH_ENUM}.", argument.node),
                argument.pos,
            )
        })
    }

    /// The subgraphs that the `graph` arguments of the `name` directives give, leaving out the
    /// graphs a directive marks as not resolving the field.
    fn named_by(
        &self,
        directives: &[Positioned<ConstDirective>],
        name: &str,
    ) -> Result<BTreeSet<ServiceName>, InvalidSpec> {
        let mut owners = BTreeSet::new();
        for directive in directives
            .iter()
            .filter(|directive| directive.node.name.node.as_str() == name)
            .filter(|directive| !resolved_elsewhere(directive))
        {
            owners.extend(self.graph_of(directive)?);
        }
        Ok(owners)
    }
}

/// The service that the `@join__graph(name:)` of a value of [`GRAPH_ENUM`] names.
fn subgraph_of(value: &Positioned<EnumValueDefinition>) -> Result<ServiceName, InvalidSpec> {
    value
        .node
        .directives
        .iter()
        .find(|directive| directive.node.name.node.as_str() == GRAPH_DIRECTIVE)
        .and_then(|directive| directive.node.get_argument("name"))
        .and_then(|name| {
            if let Value::String(name) = &name.node {
                ServiceName::new(name).ok()
            } else {
                None
            }
        })
        .ok_or_else(|| {
            malformed(
                format!("The graph {} names no service.", value.node.value.node),
                value.pos,
            )
        })
}

/// Whether the directive marks its graph as not resolving the field.
fn resolved_elsewhere(directive: &Positioned<ConstDirective>) -> bool {
    NOT_RESOLVED_HERE.iter().any(|name| {
        directive
            .node
            .get_argument(name)
            .is_some_and(|value| value.node == Value::Boolean(true))
    })
}

/// Whether one of the directives is a `@join__field` that names a graph.
fn names_field_graphs(directives: &[Positioned<ConstDirective>]) -> bool {
    directives.iter().any(|directive| {
        directive.node.name.node.as_str() == FIELD_DIRECTIVE
            && directive.node.get_argument("graph").is_some()
    })
}

/// Whether one of the directives is a `@join__field` with an argument of [`FEDERATION_HINTS`].
fn carries_federation_hints(directives: &[Positioned<ConstDirective>]) -> bool {
    directives
        .iter()
        .filter(|directive| directive.node.name.node.as_str() == FIELD_DIRECTIVE)
        .any(|directive| {
            FEDERATION_HINTS
                .iter()
                .any(|name| directive.node.get_argument(name).is_some())
        })
}

/// Shares equal owner sets and equal return-type texts.
#[derive(Default)]
struct Interner {
    owners: HashMap<BTreeSet<ServiceName>, Owners>,
    texts: HashSet<Arc<str>>,
}

impl Interner {
    fn owners(&mut self, set: BTreeSet<ServiceName>) -> Owners {
        let shared = self
            .owners
            .entry(set)
            .or_insert_with_key(|set| set.iter().cloned().collect());
        Arc::clone(shared)
    }

    fn text(&mut self, text: String) -> Arc<str> {
        if let Some(shared) = self.texts.get(text.as_str()) {
            return Arc::clone(shared);
        }
        let shared: Arc<str> = Arc::from(text);
        self.texts.insert(Arc::clone(&shared));
        shared
    }
}

/// The parts read so far.
struct Reader<'a> {
    graphs: &'a Graphs,
    fields: Vec<(GraphQlCoordinate, GraphQlField)>,
    federated: HashMap<GraphQlCoordinate, FederatedField>,
    possible_types: Vec<(GqlName, GqlName)>,
    type_owners: HashMap<GqlName, Owners>,
    interner: Interner,
}

impl<'a> Reader<'a> {
    fn new(graphs: &'a Graphs) -> Self {
        Self {
            graphs,
            fields: Vec::new(),
            federated: HashMap::new(),
            possible_types: Vec::new(),
            type_owners: HashMap::new(),
            interner: Interner::default(),
        }
    }

    /// Adds an object, interface or union type; every other kind holds nothing to select.
    fn add_type(&mut self, definition: &Positioned<TypeDefinition>) -> Result<(), InvalidSpec> {
        let node = &definition.node;
        let (fields, implements, members): Members<'_> = match &node.kind {
            TypeKind::Object(object) => {
                (object.fields.as_slice(), object.implements.as_slice(), &[])
            }
            TypeKind::Interface(interface) => (interface.fields.as_slice(), &[], &[]),
            TypeKind::Union(union) => (&[], &[], union.members.as_slice()),
            TypeKind::Scalar | TypeKind::Enum(_) | TypeKind::InputObject(_) => return Ok(()),
        };
        let type_name = graph_name(node.name.node.as_str(), node.name.pos)?;
        let owners = self.graphs.named_by(&node.directives, TYPE_DIRECTIVE)?;
        let owners = self.interner.owners(owners);
        for interface in implements {
            let interface = graph_name(interface.node.as_str(), interface.pos)?;
            self.possible_types.push((interface, type_name.clone()));
        }
        for member in members {
            let member = graph_name(member.node.as_str(), member.pos)?;
            self.possible_types.push((type_name.clone(), member));
        }
        for field in fields {
            self.add_field(&type_name, field, &owners)?;
        }
        self.type_owners.insert(type_name, owners);
        Ok(())
    }

    fn add_field(
        &mut self,
        type_name: &GqlName,
        field: &Positioned<FieldDefinition>,
        type_owners: &Owners,
    ) -> Result<(), InvalidSpec> {
        let node = &field.node;
        let name = graph_name(node.name.node.as_str(), node.name.pos)?;
        let coordinate = GraphQlCoordinate::new(type_name.clone(), name);
        let return_type = graph_name(named_type(&node.ty.node), node.ty.pos)?;
        let owners = if names_field_graphs(&node.directives) {
            let owners = self.graphs.named_by(&node.directives, FIELD_DIRECTIVE)?;
            self.interner.owners(owners)
        } else {
            Arc::clone(type_owners)
        };
        let arguments = node
            .arguments
            .iter()
            .map(|argument| self.argument(&argument.node))
            .collect();
        let federated = FederatedField {
            return_type: self.interner.text(node.ty.node.to_string()),
            owners,
            federation_hints: carries_federation_hints(&node.directives),
            arguments,
        };
        self.federated.insert(coordinate.clone(), federated);
        self.fields.push((
            coordinate,
            GraphQlField {
                return_type,
                flags: PermissionFlags::NONE,
            },
        ));
        Ok(())
    }

    /// The name, the type and the presence of a default value of one argument of a field.
    fn argument(&mut self, argument: &InputValueDefinition) -> FederatedArgument {
        FederatedArgument {
            name: argument.name.node.to_string(),
            type_text: self.interner.text(argument.ty.node.to_string()),
            has_default: argument.default_value.is_some(),
        }
    }

    fn finish(self) -> Result<SupergraphParts, InvalidSpec> {
        Ok(SupergraphParts {
            types: GraphQlTypeGraph::new(self.fields, self.possible_types)?,
            fields: self.federated,
            type_owners: self.type_owners,
            subgraphs: self.graphs.subgraphs(),
        })
    }
}

#[cfg(test)]
mod tests;
