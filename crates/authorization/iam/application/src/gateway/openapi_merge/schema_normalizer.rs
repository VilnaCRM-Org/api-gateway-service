//! Rewrites the schemas of an `OpenAPI` 3.0 document into their `OpenAPI` 3.1 form (FR-3, ADR 0033).

use async_graphql::indexmap::IndexMap;
use async_graphql::{Name, Value as ConstValue};

/// The members of a JSON object, in document order.
type Members = IndexMap<Name, ConstValue>;

/// The members whose value is literal data (an example, a default, an enumeration, an extension)
/// and never a schema: nothing under them is rewritten.
const LITERAL_MEMBERS: [&str; 5] = ["example", "examples", "default", "enum", "const"];

/// The prefix of a specification extension member, whose value is literal data.
const EXTENSION_PREFIX: &str = "x-";

/// The members whose value maps names to objects: its keys are names chosen by the author (a
/// property may be called `example`, a response `default`), so each entry is walked whatever its
/// name.
const NAME_MAPS: [&str; 17] = [
    "paths",
    "properties",
    "patternProperties",
    "dependentSchemas",
    "definitions",
    "$defs",
    "schemas",
    "responses",
    "parameters",
    "requestBodies",
    "headers",
    "securitySchemes",
    "links",
    "callbacks",
    "content",
    "encoding",
    "variables",
];

/// The type name a nullable schema gains in `OpenAPI` 3.1.
const NULL_TYPE: &str = "null";

/// Normalises the schemas of an `OpenAPI` 3.0 document to `OpenAPI` 3.1.
///
/// In every schema of a document whose `openapi` member starts with `3.0.`, `nullable: true` becomes a
/// type union with `"null"` (and adds `null` to an `enum`), `nullable: false` is dropped, and a
/// boolean `exclusiveMinimum` or `exclusiveMaximum` takes the value of `minimum` or `maximum`, which
/// is dropped. Any other document is returned unchanged, and so are literal values (examples,
/// defaults, enumerations, extensions) and every other 3.0 construct. The order of the members is
/// kept, so the merged document stays deterministic.
#[derive(Debug, Default, Clone, Copy)]
pub struct SchemaNormalizer;

impl SchemaNormalizer {
    /// The document with its schemas in their `OpenAPI` 3.1 form; a document that does not declare
    /// `OpenAPI` 3.0 is returned unchanged.
    #[must_use]
    pub fn normalize(document: ConstValue) -> ConstValue {
        if declares_openapi_30(&document) {
            walk(document)
        } else {
            document
        }
    }
}

/// Whether the value is an object whose `openapi` member is a `3.0.x` version.
fn declares_openapi_30(document: &ConstValue) -> bool {
    let ConstValue::Object(members) = document else {
        return false;
    };
    matches!(members.get("openapi"), Some(ConstValue::String(version)) if version.starts_with("3.0."))
}

/// Normalises a value found at a keyword position: every object in it is treated as a possible
/// schema.
fn walk(value: ConstValue) -> ConstValue {
    if let ConstValue::Object(members) = value {
        ConstValue::Object(normalize_object(members))
    } else if let ConstValue::List(items) = value {
        ConstValue::List(items.into_iter().map(walk).collect())
    } else {
        value
    }
}

/// Normalises the members of an object, then the object itself as a schema.
fn normalize_object(members: Members) -> Members {
    let mut members = members
        .into_iter()
        .map(|(key, value)| {
            let value = walk_member(&key, value);
            (key, value)
        })
        .collect();
    rewrite_nullable(&mut members);
    rewrite_exclusive_bound(&mut members, "minimum", "exclusiveMinimum");
    rewrite_exclusive_bound(&mut members, "maximum", "exclusiveMaximum");
    members
}

/// Normalises the value of the member `key`: literal data is kept, a name map is walked entry by
/// entry, anything else is walked.
fn walk_member(key: &Name, value: ConstValue) -> ConstValue {
    let key = key.as_str();
    if is_literal(key) {
        value
    } else if NAME_MAPS.contains(&key) {
        walk_name_map(value)
    } else {
        walk(value)
    }
}

/// Whether the member `key` holds literal data.
fn is_literal(key: &str) -> bool {
    LITERAL_MEMBERS.contains(&key) || key.starts_with(EXTENSION_PREFIX)
}

/// Walks each entry of a map whose keys are names; a value that is not an object (the parameter
/// list of an operation) is walked as it is.
fn walk_name_map(value: ConstValue) -> ConstValue {
    if let ConstValue::Object(entries) = value {
        ConstValue::Object(
            entries
                .into_iter()
                .map(|(name, entry)| (name, walk(entry)))
                .collect(),
        )
    } else {
        walk(value)
    }
}

/// Replaces a boolean `nullable`: `true` with a type union with `"null"` when the schema has a
/// type; the member itself is always dropped. A `nullable` that is not a boolean is kept.
fn rewrite_nullable(members: &mut Members) {
    let Some(&ConstValue::Boolean(nullable)) = members.get("nullable") else {
        return;
    };
    members.shift_remove("nullable");
    if nullable && members.contains_key("type") {
        add_null_type(members);
        add_null_enum(members);
    }
}

/// Adds `"null"` to the `type` of the schema: a single type becomes a list of two, a list gains it
/// once. A type of any other shape is kept.
fn add_null_type(members: &mut Members) {
    let Some(kind) = members.get_mut("type") else {
        return;
    };
    if let ConstValue::String(name) = kind {
        *kind = ConstValue::List(vec![
            ConstValue::String(std::mem::take(name)),
            ConstValue::String(NULL_TYPE.to_owned()),
        ]);
    } else if let ConstValue::List(names) = kind {
        push_once(names, ConstValue::String(NULL_TYPE.to_owned()));
    }
}

/// Adds `null` to the `enum` of the schema, once, so a nullable enumeration still accepts `null`.
fn add_null_enum(members: &mut Members) {
    if let Some(ConstValue::List(values)) = members.get_mut("enum") {
        push_once(values, ConstValue::Null);
    }
}

/// Appends `item` unless the list already holds it.
fn push_once(items: &mut Vec<ConstValue>, item: ConstValue) {
    if !items.contains(&item) {
        items.push(item);
    }
}

/// Replaces a boolean `exclusive` bound: `true` takes the value of `bound`, which is dropped;
/// `false`, or `true` without a `bound`, is dropped and `bound` kept. A numeric `exclusive` bound
/// is already the 3.1 form and is kept.
fn rewrite_exclusive_bound(members: &mut Members, bound: &str, exclusive: &str) {
    let Some(&ConstValue::Boolean(is_exclusive)) = members.get(exclusive) else {
        return;
    };
    let limit = if is_exclusive {
        members.shift_remove(bound)
    } else {
        None
    };
    match limit {
        Some(limit) => {
            members.insert(Name::new(exclusive), limit);
        }
        None => {
            members.shift_remove(exclusive);
        }
    }
}

#[cfg(test)]
mod tests;
