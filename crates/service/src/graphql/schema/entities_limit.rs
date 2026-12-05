//! The cap on the entity representations of one request (FR-17).
//!
//! The complexity limit counts `_entities` as one field whatever the length of its
//! `representations` list, and every representation runs a reference resolver (for a `Role`, one
//! rule decision and one lookup). [`EntitiesLimit`] counts the representations that the
//! operations of a document pass to `_entities`, through aliases, inline fragments, fragment
//! spreads, variables and variable defaults, and refuses a request above
//! [`MAX_ENTITY_REPRESENTATIONS`] before validation and before any resolver runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_graphql::extensions::{Extension, ExtensionContext, ExtensionFactory, NextParseQuery};
use async_graphql::parser::types::{ExecutableDocument, Field, OperationDefinition, Selection};
use async_graphql::{ErrorExtensionValues, Name, ServerError, ServerResult, Value, Variables};
use async_trait::async_trait;

use crate::graphql::handler::CODE_VALIDATION_FAILED;

/// The most representations one request may pass to `_entities`, over every `_entities` field of
/// an operation.
///
/// It equals the largest page (`first: 100`) of the list fields of the schema, so a federation
/// router may still resolve a full page of entities in one request, while one request cannot fan
/// out into thousands of reference resolvers that the complexity limit does not see.
pub const MAX_ENTITY_REPRESENTATIONS: usize = 100;

/// The field that federation adds to the query root.
const ENTITIES_FIELD: &str = "_entities";

/// The argument of [`ENTITIES_FIELD`] that lists the representations.
const REPRESENTATIONS_ARGUMENT: &str = "representations";

/// Refuses a request whose operations pass more than [`MAX_ENTITY_REPRESENTATIONS`]
/// representations to `_entities`, with the `extensions.code` of the other request limits.
#[derive(Debug, Clone, Copy, Default)]
pub struct EntitiesLimit;

impl ExtensionFactory for EntitiesLimit {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_trait]
impl Extension for EntitiesLimit {
    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        Self::checked(next.run(ctx, query, variables).await?, variables)
    }
}

impl EntitiesLimit {
    /// The document when none of its operations passes more representations than the cap.
    fn checked(
        document: ExecutableDocument,
        variables: &Variables,
    ) -> ServerResult<ExecutableDocument> {
        let largest = document
            .operations
            .iter()
            .map(|(_name, operation)| representations(&document, &operation.node, variables))
            .max()
            .unwrap_or_default();
        if largest > MAX_ENTITY_REPRESENTATIONS {
            return Err(over_cap());
        }
        Ok(document)
    }
}

/// The error of a request over the cap: no path, the code of a validation failure.
fn over_cap() -> ServerError {
    let mut error = ServerError::new(
        format!(
            "Too many entity representations: at most {MAX_ENTITY_REPRESENTATIONS} per request."
        ),
        None,
    );
    let mut extensions = ErrorExtensionValues::default();
    extensions.set("code", CODE_VALIDATION_FAILED);
    error.extensions = Some(extensions);
    error
}

/// The representations that `operation` passes to every `_entities` field of its root selection.
fn representations(
    document: &ExecutableDocument,
    operation: &OperationDefinition,
    variables: &Variables,
) -> usize {
    let mut count = Count {
        document,
        variables,
        defaults: operation
            .variable_definitions
            .iter()
            .filter_map(|definition| {
                let default = definition.node.default_value.as_ref()?;
                Some((definition.node.name.node.clone(), default.node.clone()))
            })
            .collect(),
        visited: BTreeSet::new(),
    };
    count.selections(&operation.selection_set.node.items)
}

/// The walk of the root selection of one operation.
struct Count<'doc> {
    document: &'doc ExecutableDocument,
    variables: &'doc Variables,
    /// The defaults of the variable definitions of the operation.
    defaults: BTreeMap<Name, Value>,
    /// The fragments entered so far: each is counted once, so a repeat or a cycle ends.
    visited: BTreeSet<Name>,
}

impl Count<'_> {
    /// The representations of the `_entities` fields of `selections`, through fragments.
    fn selections(&mut self, selections: &[async_graphql::Positioned<Selection>]) -> usize {
        selections
            .iter()
            .map(|selection| match &selection.node {
                Selection::Field(field) => self.field(&field.node),
                Selection::InlineFragment(fragment) => {
                    self.selections(&fragment.node.selection_set.node.items)
                }
                Selection::FragmentSpread(spread) => self.spread(&spread.node.fragment_name.node),
            })
            .fold(0, usize::saturating_add)
    }

    /// The representations of the fragment `name`, the first time it is entered.
    fn spread(&mut self, name: &Name) -> usize {
        let document = self.document;
        match document.fragments.get(name) {
            Some(fragment) if self.visited.insert(name.clone()) => {
                self.selections(&fragment.node.selection_set.node.items)
            }
            _ => 0,
        }
    }

    /// The representations that `field` lists when it is `_entities`: the length of the list, 1
    /// for a single value (coerced to a list of one), and 0 for an argument that does not resolve
    /// (execution refuses the missing variable).
    fn field(&self, field: &Field) -> usize {
        if field.name.node != ENTITIES_FIELD {
            return 0;
        }
        let Some(argument) = field.get_argument(REPRESENTATIONS_ARGUMENT) else {
            return 0;
        };
        let resolved = argument.node.clone().into_const_with(|name| {
            self.variables
                .get(&name)
                .or_else(|| self.defaults.get(&name))
                .cloned()
                .ok_or(())
        });
        match resolved {
            Ok(Value::List(items)) => items.len(),
            Ok(_single) => 1,
            Err(()) => 0,
        }
    }
}

#[cfg(test)]
mod tests;
