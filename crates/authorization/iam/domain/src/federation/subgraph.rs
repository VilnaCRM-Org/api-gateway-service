//! The model of a Federation v2 subgraph schema: its types, their fields with argument lists and
//! type references, the `@key` field sets of its entities and the `@shareable` and `@external`
//! marks of its fields.
//!
//! The model holds what the composition rules of ADR 0034 compare between subgraphs; directives
//! outside the supported subset never reach it, because the parser refuses them. Routing URLs are
//! deployment data of the subgraph registration and never part of the schema.

use std::collections::BTreeMap;

use crate::value_object::service_name::ServiceName;

/// The name of a subgraph: the service that publishes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubgraphName(ServiceName);

impl SubgraphName {
    /// The subgraph of a service.
    #[must_use]
    pub const fn new(service: ServiceName) -> Self {
        Self(service)
    }

    /// The service that publishes the subgraph.
    #[must_use]
    pub const fn service(&self) -> &ServiceName {
        &self.0
    }

    /// The value of the subgraph in the supergraph's `join__Graph` enum: the service name in upper
    /// case with every `-` written as `_`.
    #[must_use]
    pub fn graph_value(&self) -> String {
        self.0
            .as_str()
            .chars()
            .map(|character| {
                if character == '-' {
                    '_'
                } else {
                    character.to_ascii_uppercase()
                }
            })
            .collect()
    }
}

impl std::fmt::Display for SubgraphName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

/// The schema of one subgraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphSchema {
    /// The subgraph.
    pub name: SubgraphName,
    /// The names of its root operation types.
    pub roots: RootTypes,
    /// Its types by name, extensions merged into the type they extend, without the federation
    /// built-ins (`_Any`, `_Entity`, `_Service`, `FieldSet`, the `link__` and `federation__`
    /// definitions and the root fields `_service` and `_entities`).
    pub types: BTreeMap<String, SubgraphType>,
}

/// The names of the root operation types, `Query`, `Mutation` and `Subscription` unless a
/// `schema` definition names others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootTypes {
    /// The query root.
    pub query: String,
    /// The mutation root.
    pub mutation: String,
    /// The subscription root.
    pub subscription: String,
}

impl Default for RootTypes {
    fn default() -> Self {
        Self {
            query: "Query".to_owned(),
            mutation: "Mutation".to_owned(),
            subscription: "Subscription".to_owned(),
        }
    }
}

/// The kind of a type definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubgraphTypeKind {
    /// A scalar.
    Scalar,
    /// An object type.
    Object,
    /// An interface.
    Interface,
    /// A union.
    Union,
    /// An enum.
    Enum,
    /// An input object.
    InputObject,
}

/// One type of a subgraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphType {
    /// The kind of the type.
    pub kind: SubgraphTypeKind,
    /// The interfaces an object or interface implements, in document order.
    pub implements: Vec<String>,
    /// The fields of an object or interface, in document order.
    pub fields: Vec<SubgraphField>,
    /// The fields of an input object, in document order.
    pub input_fields: Vec<SubgraphInputValue>,
    /// The members of a union or the values of an enum, in document order.
    pub members: Vec<String>,
    /// The `@key` field sets of an entity, in document order; empty for a type that is no entity.
    pub keys: Vec<EntityKey>,
}

impl SubgraphType {
    /// A type of `kind` without implemented interfaces, fields, members or keys.
    #[must_use]
    pub const fn new(kind: SubgraphTypeKind) -> Self {
        Self {
            kind,
            implements: Vec::new(),
            fields: Vec::new(),
            input_fields: Vec::new(),
            members: Vec::new(),
            keys: Vec::new(),
        }
    }
}

/// A field of an object or interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphField {
    /// The field name.
    pub name: String,
    /// The type reference as written in SDL, such as `[Project!]!`.
    pub type_ref: String,
    /// The arguments, in document order.
    pub arguments: Vec<SubgraphInputValue>,
    /// Whether the field or its type carries `@shareable`.
    pub shareable: bool,
    /// Whether the field or its type carries `@external`.
    pub external: bool,
}

/// An argument of a field or a field of an input object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphInputValue {
    /// The name.
    pub name: String,
    /// The type reference as written in SDL.
    pub type_ref: String,
    /// The default value printed as GraphQL, when one is declared.
    pub default_value: Option<String>,
}

/// One `@key` of an entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityKey {
    /// The field set, with every run of white space written as one space, such as `id` or
    /// `id organization { id }`.
    pub fields: String,
    /// Whether the subgraph resolves the entity from this key (`resolvable`, `true` unless set
    /// to `false`).
    pub resolvable: bool,
}

#[cfg(test)]
mod tests;
