//! The variable values of a request that may bypass the router (QA-3 of issue #27, FR-26).
//!
//! The router coerces the variable values of every request to the types their definitions declare
//! before it plans the operation, and answers a value that does not coerce with a `BAD_USER_INPUT`
//! error and no data. The plan of an operation does not depend on the variables, so the values are
//! checked on every request, against the declared types that the plan keeps.
//!
//! An operation may bypass the router only when every variable it declares is of a built-in scalar
//! type, nullable or not: a list, an input object, an enum or a custom scalar is left to the router.
//! A request then bypasses it only when its `variables` are absent or an object that holds no
//! member the operation does not declare, and the value of every declared variable coerces: a
//! non-null variable has a value other than `null`; `Int` takes a JSON integer within 32 bits,
//! `Float` a JSON number, `String` a JSON string, `ID` a JSON string or an integer within 64 bits
//! and `Boolean` a JSON boolean; a nullable variable also takes `null` or no value. Anything else,
//! `null` variables among them, goes to the router: a wrong guess may only cost the bypass, never
//! change an answer. The adapter that reads the JSON of a request hands the values over as
//! [`VariableValues`], each read as a [`VariableValue`].

use std::sync::Arc;

use iam_domain::PendingValidation;

/// What the router's coercion reads of one JSON variable value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableValue {
    /// `null`.
    Null,
    /// A JSON integer within 64 bits.
    Integer(i64),
    /// Any other JSON number: a fraction, an exponent or an integer past 64 bits.
    Number,
    /// A JSON string.
    String,
    /// `true` or `false`.
    Boolean,
    /// A JSON array or object.
    Other,
}

/// The members of the `variables` object of a request.
pub trait VariableValues {
    /// The number of members.
    fn count(&self) -> usize;

    /// What the router's coercion reads of the member `name`; `None` when there is none.
    fn value(&self, name: &str) -> Option<VariableValue>;
}

/// The declared types of the variables of an operation that may bypass the router, which the
/// values of each request must coerce to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BypassVariables {
    declared: Arc<[Declared]>,
}

/// One declared variable.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Declared {
    name: String,
    scalar: Scalar,
    required: bool,
}

/// A built-in scalar type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scalar {
    Int,
    Float,
    String,
    Id,
    Boolean,
}

impl BypassVariables {
    /// The declared variables of `pending`; `None` when one is not of a built-in scalar type, or
    /// when one name is declared with two types.
    #[must_use]
    pub fn of(pending: &PendingValidation) -> Option<Self> {
        let mut declared: Vec<Declared> = Vec::new();
        for (name, type_text) in pending.variables() {
            if declared.iter().any(|variable| variable.name == name) {
                return None;
            }
            declared.push(Declared::of(name, type_text)?);
        }
        Some(Self {
            declared: declared.into(),
        })
    }

    /// Whether the router would coerce `values`, the members of the `variables` object of a
    /// request or `None` when it has no `variables`, to the declared variables: no member is
    /// undeclared and the value of each declared variable coerces to its type.
    #[must_use]
    pub fn accept(&self, values: Option<&dyn VariableValues>) -> bool {
        let Some(values) = values else {
            return self.declared.iter().all(|variable| variable.accepts(None));
        };
        let declared = self
            .declared
            .iter()
            .filter(|variable| values.value(&variable.name).is_some())
            .count();
        declared == values.count()
            && self
                .declared
                .iter()
                .all(|variable| variable.accepts(values.value(&variable.name)))
    }

    /// The approximate bytes it holds besides itself.
    pub(crate) fn weight(&self) -> usize {
        self.declared
            .iter()
            .map(|variable| size_of::<Declared>().saturating_add(variable.name.len()))
            .fold(0, usize::saturating_add)
    }
}

impl Declared {
    /// The variable `name` of the type printed as `type_text`; `None` when that type is not a
    /// built-in scalar or its non-null form.
    fn of(name: &str, type_text: &str) -> Option<Self> {
        let (named, required) = type_text
            .strip_suffix('!')
            .map_or((type_text, false), |named| (named, true));
        Some(Self {
            name: name.to_owned(),
            scalar: Scalar::named(named)?,
            required,
        })
    }

    /// Whether the router coerces `value`, `None` when the request gives none.
    fn accepts(&self, value: Option<VariableValue>) -> bool {
        match value {
            None | Some(VariableValue::Null) => !self.required,
            Some(value) => self.scalar.coerces(value),
        }
    }
}

impl Scalar {
    /// The built-in scalar called `name`.
    fn named(name: &str) -> Option<Self> {
        match name {
            "Int" => Some(Self::Int),
            "Float" => Some(Self::Float),
            "String" => Some(Self::String),
            "ID" => Some(Self::Id),
            "Boolean" => Some(Self::Boolean),
            _other => None,
        }
    }

    /// Whether the router coerces `value`, which is not `null`, to this scalar.
    fn coerces(self, value: VariableValue) -> bool {
        match (self, value) {
            (Self::Int, VariableValue::Integer(integer)) => i32::try_from(integer).is_ok(),
            (Self::Float, VariableValue::Integer(_) | VariableValue::Number)
            | (Self::String | Self::Id, VariableValue::String)
            | (Self::Id, VariableValue::Integer(_))
            | (Self::Boolean, VariableValue::Boolean) => true,
            _other => false,
        }
    }
}

#[cfg(test)]
mod tests;
