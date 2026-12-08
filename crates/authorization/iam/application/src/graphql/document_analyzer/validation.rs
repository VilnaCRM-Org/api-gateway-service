//! The router's validation of an operation, as far as it needs no argument definition (QA-2 of
//! issue #27, FR-26).
//!
//! An operation may bypass the router only when the router would accept it, so the analysis
//! vouches for the rules of GraphQL validation it can check on the document and the type graph,
//! and leaves the rest to the argument definitions of the supergraph as a [`PendingValidation`].
//! It vouches only for a plain document, and for any other one the operation keeps the router,
//! which validates it: one operation, no directive, every fragment spread, every declared
//! variable read and every read variable declared, once and without a default value, no argument
//! given twice, no introspection field but `__typename` (without arguments or selections), and,
//! for each response name of each selection set (fragments merged), one field with one list of
//! arguments. The walk visits at most [`MAX_VISITS`] selections: a document whose fragments
//! expand further keeps the router rather than costing the gateway the expansion.
//!
//! Argument values are read as literals ([`Value`]), with each variable written as the enum value
//! `$name`, which no document can spell. The type each variable declares is recorded too: the
//! router coerces the values of every request to it (QA-3 of issue #27).

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use async_graphql::parser::Positioned;
use async_graphql::parser::types::{
    ExecutableDocument, Field, FragmentDefinition, FragmentSpread, InlineFragment,
    OperationDefinition, Selection, SelectionSet,
};
use async_graphql::{Name, Number, Value};
use iam_domain::{
    ArgumentUse, ArgumentValue, GqlName, GraphQlCoordinate, GraphQlTypeGraph, PendingValidation,
};

use super::resolution::root_type;

/// The field every type has, which takes no argument and selects nothing.
const TYPENAME_FIELD: &str = "__typename";

/// The most selections the walk visits, fragments expanded.
const MAX_VISITS: usize = 10_000;

/// The prefix that marks a variable among literal values.
const VARIABLE_MARK: char = '$';

/// What validating `operation` of `document` against `graph` leaves to the argument definitions;
/// `None` when the analysis cannot vouch for the rest of the router's validation.
pub(super) fn pending(
    document: &ExecutableDocument,
    operation: &OperationDefinition,
    graph: &GraphQlTypeGraph,
) -> Option<PendingValidation> {
    let plain = document.operations.iter().count() == 1
        && operation.directives.is_empty()
        && document
            .fragments
            .values()
            .all(|fragment| fragment.node.directives.is_empty());
    if !plain {
        return None;
    }
    let mut walk = Walk {
        graph,
        fragments: &document.fragments,
        variables: declared(operation)?,
        visits: 0,
        spread: HashSet::new(),
        read: HashSet::new(),
        pending: PendingValidation::default(),
    };
    let root = root_type(operation.ty).ok()?;
    walk.merge(&[(&operation.selection_set.node, root)])?;
    let every_fragment_spread = walk.spread.len() == document.fragments.len();
    let every_variable_read = walk.read.len() == walk.variables.len();
    if !(every_fragment_spread && every_variable_read) {
        return None;
    }
    for definition in &operation.variable_definitions {
        let definition = &definition.node;
        walk.pending.add_variable(
            definition.name.node.as_str(),
            &definition.var_type.node.to_string(),
        );
    }
    Some(walk.pending)
}

/// The type each variable declares, as printed; `None` for a variable declared twice, with a
/// default value or with a directive.
fn declared(operation: &OperationDefinition) -> Option<HashMap<&str, String>> {
    let mut variables = HashMap::with_capacity(operation.variable_definitions.len());
    for definition in &operation.variable_definitions {
        let definition = &definition.node;
        let plain = definition.default_value.is_none() && definition.directives.is_empty();
        let name = definition.name.node.as_str();
        if !plain || variables.contains_key(name) {
            return None;
        }
        variables.insert(name, definition.var_type.node.to_string());
    }
    Some(variables)
}

/// A field selected on a parent type, with its arguments read as literals.
struct Selected<'a> {
    field: &'a Field,
    parent: GqlName,
    arguments: Arguments<'a>,
}

/// The name and the literal value of each argument of a field selection, in the order written.
type Arguments<'a> = Vec<(&'a str, Value)>;

/// What one selection adds to the fields of a selection set.
enum Expanded<'a> {
    /// A field.
    Field(Selected<'a>),
    /// The selection set of a fragment, on the type it applies to.
    Set(&'a SelectionSet, GqlName),
}

/// The state of the walk over one operation.
struct Walk<'a> {
    graph: &'a GraphQlTypeGraph,
    fragments: &'a HashMap<Name, Positioned<FragmentDefinition>>,
    variables: HashMap<&'a str, String>,
    visits: usize,
    spread: HashSet<&'a str>,
    read: HashSet<String>,
    pending: PendingValidation,
}

impl<'a> Walk<'a> {
    /// Checks the fields that `sets` select together, each set on its parent type, by response
    /// name, and then the fields below each name.
    fn merge(&mut self, sets: &[(&'a SelectionSet, GqlName)]) -> Option<()> {
        let mut index: HashMap<&'a str, usize> = HashMap::new();
        let mut groups: Vec<Vec<Selected<'a>>> = Vec::new();
        for selected in self.flatten(sets)? {
            let name = selected.field.response_key().node.as_str();
            let at = *index.entry(name).or_insert(groups.len());
            match groups.get_mut(at) {
                Some(group) => group.push(selected),
                None => groups.push(vec![selected]),
            }
        }
        groups.iter().try_for_each(|group| self.group(group))
    }

    /// The fields that `sets` select, through their inline fragments and fragment spreads, each
    /// checked on its own; `None` past [`MAX_VISITS`] or for a selection the analysis does not
    /// vouch for.
    fn flatten(&mut self, sets: &[(&'a SelectionSet, GqlName)]) -> Option<Vec<Selected<'a>>> {
        let mut pending = sets.to_vec();
        let mut selected = Vec::new();
        while let Some((set, parent)) = pending.pop() {
            for item in &set.items {
                match self.expand(&item.node, &parent)? {
                    Expanded::Field(field) => selected.push(field),
                    Expanded::Set(set, condition) => pending.push((set, condition)),
                }
            }
        }
        Some(selected)
    }

    /// What one selection on `parent` adds: a field, or the selection set of a fragment.
    fn expand(&mut self, item: &'a Selection, parent: &GqlName) -> Option<Expanded<'a>> {
        self.visits = self.visits.saturating_add(1);
        if self.visits > MAX_VISITS {
            return None;
        }
        match item {
            Selection::Field(field) => Some(Expanded::Field(Selected {
                field: &field.node,
                parent: parent.clone(),
                arguments: self.field(&field.node)?,
            })),
            Selection::InlineFragment(fragment) => inline(&fragment.node, parent),
            Selection::FragmentSpread(spread) => self.spread(&spread.node),
        }
    }

    /// The selection set of the fragment that `spread` names, on its type condition; `None` for
    /// a spread with a directive.
    fn spread(&mut self, spread: &'a FragmentSpread) -> Option<Expanded<'a>> {
        let name = spread.fragment_name.node.as_str();
        let definition = &self.fragments.get(name)?.node;
        if !spread.directives.is_empty() {
            return None;
        }
        self.spread.insert(name);
        let condition = GqlName::parse(definition.type_condition.node.on.node.as_str())?;
        Some(Expanded::Set(&definition.selection_set.node, condition))
    }

    /// Checks one field selection on its own and reads its arguments: no directive, no argument
    /// given twice, every variable it reads declared, and no introspection field but
    /// `__typename`, which takes neither arguments nor selections.
    fn field(&mut self, field: &'a Field) -> Option<Arguments<'a>> {
        let name = field.name.node.as_str();
        let mut names = HashSet::with_capacity(field.arguments.len());
        let typename = name == TYPENAME_FIELD
            && field.arguments.is_empty()
            && field.selection_set.node.items.is_empty();
        let plain = field.directives.is_empty()
            && field
                .arguments
                .iter()
                .all(|(argument, _value)| names.insert(argument.node.as_str()))
            && (typename || !name.starts_with("__"));
        if !plain {
            return None;
        }
        let arguments: Arguments<'a> = field
            .arguments
            .iter()
            .map(|(argument, value)| {
                let Ok(literal) = value
                    .node
                    .clone()
                    .into_const_with(|name| Ok::<_, Infallible>(marked(&name)));
                (argument.node.as_str(), literal)
            })
            .collect();
        arguments
            .iter()
            .try_for_each(|(_name, value)| self.read(value))?;
        Some(arguments)
    }

    /// Marks the variables that `value` reads; `None` for one that is not declared.
    fn read(&mut self, value: &Value) -> Option<()> {
        match value {
            Value::Enum(name) => match variable(name) {
                Some(variable) => {
                    self.variables.contains_key(variable).then_some(())?;
                    self.read.insert(variable.to_owned());
                    Some(())
                }
                None => Some(()),
            },
            Value::List(items) => items.iter().try_for_each(|item| self.read(item)),
            Value::Object(fields) => fields.values().try_for_each(|item| self.read(item)),
            Value::Null
            | Value::Number(_)
            | Value::String(_)
            | Value::Boolean(_)
            | Value::Binary(_) => Some(()),
        }
    }

    /// Checks the selections of one response name: one field with one list of arguments; records
    /// the arguments of each selection and the fields whose types must be equal, then checks the
    /// fields below them together.
    fn group(&mut self, group: &[Selected<'a>]) -> Option<()> {
        let (first, others) = group.split_first()?;
        let one_field = others.iter().all(|other| {
            other.field.name.node == first.field.name.node && other.arguments == first.arguments
        });
        if !one_field {
            return None;
        }
        if first.field.name.node.as_str() == TYPENAME_FIELD {
            return Some(());
        }
        let first_at = coordinate(first)?;
        let mut below = Vec::new();
        for selected in group {
            let at = coordinate(selected)?;
            self.pending.add_same_type(&first_at, &at);
            if !selected.field.selection_set.node.items.is_empty() {
                let returned = self.graph.field(&at)?.return_type.clone();
                below.push((&selected.field.selection_set.node, returned));
            }
            let arguments = self.arguments(&selected.arguments);
            self.pending.add_use(ArgumentUse {
                coordinate: at,
                arguments,
            });
        }
        self.merge(&below)
    }

    /// The name and what validation reads of the value of each argument, in the order written.
    fn arguments(&self, arguments: &[(&str, Value)]) -> Vec<(String, ArgumentValue)> {
        arguments
            .iter()
            .map(|(name, value)| ((*name).to_owned(), self.value_of(value)))
            .collect()
    }

    /// What validation reads of `value`.
    fn value_of(&self, value: &Value) -> ArgumentValue {
        match value {
            Value::Enum(name) => variable(name)
                .and_then(|variable| self.variables.get(variable))
                .cloned()
                .map_or(ArgumentValue::Other, ArgumentValue::Variable),
            Value::Null => ArgumentValue::Null,
            Value::Number(number) => number_of(number),
            Value::String(_) => ArgumentValue::String,
            Value::Boolean(_) => ArgumentValue::Boolean,
            Value::Binary(_) | Value::List(_) | Value::Object(_) => ArgumentValue::Other,
        }
    }
}

/// The enum value that stands for the variable `name` among literals.
fn marked(name: &Name) -> Value {
    Value::Enum(Name::new(format!("{VARIABLE_MARK}{name}")))
}

/// The variable that the enum value `name` stands for, when it stands for one.
fn variable(name: &Name) -> Option<&str> {
    name.as_str().strip_prefix(VARIABLE_MARK)
}

/// The selection set of `fragment`, on its type condition or else on `parent`; `None` for a
/// fragment with a directive.
fn inline<'a>(fragment: &'a InlineFragment, parent: &GqlName) -> Option<Expanded<'a>> {
    if !fragment.directives.is_empty() {
        return None;
    }
    let condition = match &fragment.type_condition {
        Some(condition) => GqlName::parse(condition.node.on.node.as_str())?,
        None => parent.clone(),
    };
    Some(Expanded::Set(&fragment.selection_set.node, condition))
}

/// The coordinate of a selected field.
fn coordinate(selected: &Selected<'_>) -> Option<GraphQlCoordinate> {
    GqlName::parse(selected.field.name.node.as_str())
        .map(|name| GraphQlCoordinate::new(selected.parent.clone(), name))
}

/// The kind of a number literal: an integer that fits 32 bits, a float, or another integer.
fn number_of(number: &Number) -> ArgumentValue {
    if number
        .as_i64()
        .is_some_and(|value| i32::try_from(value).is_ok())
    {
        ArgumentValue::Int
    } else if number.is_f64() {
        ArgumentValue::Float
    } else {
        ArgumentValue::Other
    }
}

#[cfg(test)]
mod tests;
