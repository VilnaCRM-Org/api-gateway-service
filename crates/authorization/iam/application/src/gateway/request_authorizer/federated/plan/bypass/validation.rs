//! The rest of the router's validation of an operation that may bypass it, against the argument
//! definitions of the supergraph (QA-2 of issue #27, FR-26).
//!
//! The analysis vouched for the rules that need no argument definition and left the argument
//! uses and the merged fields ([`PendingValidation`]). Every argument given must be defined on its
//! field, every required argument (non-null without a default) given, and every value fit its
//! type: a variable of exactly the argument's type, or of its non-null form for a nullable
//! argument; `null` for a nullable argument; a literal of a built-in scalar (`Int` within 32 bits,
//! `Float` from an integer or a float, `String`, `ID` from a string or an integer, `Boolean`).
//! Fields that one response name merges must have the same type. Anything else, an enum, list or
//! object literal or a custom scalar among them, is left to the router, which validates it: a
//! wrong guess may only cost the bypass, never change an answer.

use iam_domain::{ArgumentUse, ArgumentValue, GraphQlCoordinate, PendingValidation};

use crate::gateway::snapshot_reads::{FederatedArgument, FederatedTypeGraph};

/// Whether every pending check of `pending` passes against `graph`.
pub(super) fn passes(graph: &FederatedTypeGraph, pending: &PendingValidation) -> bool {
    pending.uses().all(|used| arguments_fit(graph, used))
        && pending
            .same_types()
            .all(|(first, other)| same_type(graph, first, other))
}

/// Whether the arguments of one selection are defined on its field, fit their types and give
/// every required argument.
fn arguments_fit(graph: &FederatedTypeGraph, used: &ArgumentUse) -> bool {
    let Some(field) = graph.field(&used.coordinate) else {
        return false;
    };
    let defined = field.arguments();
    let given_fit = used.arguments.iter().all(|(name, value)| {
        defined
            .iter()
            .find(|argument| argument.name() == name)
            .is_some_and(|argument| accepts(argument.type_text(), value))
    });
    given_fit
        && defined
            .iter()
            .filter(|argument| argument.is_required())
            .all(|argument| given(used, argument))
}

/// Whether `used` gives `argument`.
fn given(used: &ArgumentUse, argument: &FederatedArgument) -> bool {
    used.arguments
        .iter()
        .any(|(name, _value)| name == argument.name())
}

/// Whether the fields at `first` and `other` have the same type, wrappers included.
fn same_type(
    graph: &FederatedTypeGraph,
    first: &GraphQlCoordinate,
    other: &GraphQlCoordinate,
) -> bool {
    graph
        .field(first)
        .zip(graph.field(other))
        .is_some_and(|(first, other)| first.return_type() == other.return_type())
}

/// Whether an argument of the type printed as `type_text` accepts `value`.
fn accepts(type_text: &str, value: &ArgumentValue) -> bool {
    let nullable = !type_text.ends_with('!');
    match value {
        ArgumentValue::Variable(declared) => {
            declared == type_text || (nullable && declared.strip_suffix('!') == Some(type_text))
        }
        ArgumentValue::Null => nullable,
        ArgumentValue::Int
        | ArgumentValue::Float
        | ArgumentValue::String
        | ArgumentValue::Boolean
        | ArgumentValue::Other => scalar_accepts(type_text.trim_end_matches('!'), value),
    }
}

/// Whether the built-in scalar `named` accepts the literal `value`.
fn scalar_accepts(named: &str, value: &ArgumentValue) -> bool {
    matches!(
        (named, value),
        ("Int", ArgumentValue::Int)
            | ("Float", ArgumentValue::Int | ArgumentValue::Float)
            | ("String", ArgumentValue::String)
            | ("ID", ArgumentValue::String | ArgumentValue::Int)
            | ("Boolean", ArgumentValue::Boolean)
    )
}

#[cfg(test)]
mod tests;
