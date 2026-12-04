//! The `async-graphql` adapter of the [`SubgraphSchemaParser`] port.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use async_graphql::Value;
use async_graphql::parser::types::{
    ConstDirective, EnumValueDefinition, FieldDefinition, InputValueDefinition, SchemaDefinition,
    TypeDefinition, TypeKind, TypeSystemDefinition,
};
use async_graphql::parser::{Pos, Positioned};
use iam_domain::{
    EntityKey, InvalidSpec, InvalidSubgraph, RootTypes, SubgraphField, SubgraphInputValue,
    SubgraphName, SubgraphSchema, SubgraphSchemaParser, SubgraphType, SubgraphTypeKind,
};

use super::schema_parser::{malformed, parse_document};

/// The URL of the Federation v2 specification without its minor version.
const FEDERATION_V2: &str = "https://specs.apollo.dev/federation/v2.";

/// The federation directives outside the supported subset (ADR 0034), refused where they are used.
const UNSUPPORTED: [&str; 15] = [
    "authenticated",
    "composeDirective",
    "context",
    "cost",
    "extends",
    "fromContext",
    "inaccessible",
    "interfaceObject",
    "listSize",
    "override",
    "policy",
    "provides",
    "requires",
    "requiresScopes",
    "tag",
];

/// The types that the federation specification adds to every subgraph.
const BUILT_IN_TYPES: [&str; 4] = ["_Any", "_Entity", "_Service", "FieldSet"];

/// The query root fields that the federation specification adds to every subgraph.
const BUILT_IN_ROOT_FIELDS: [&str; 2] = ["_entities", "_service"];

/// Parses Federation v2 subgraph SDL with the parser of `async-graphql`.
///
/// The size and nesting limits are those of the catalogue parser; the schema must carry
/// `@link(url: "https://specs.apollo.dev/federation/v2.x")`. A federation directive is recognised
/// under its own name, its `@link` namespace (`@federation__requires`) and an `as` rename of its
/// import; one outside `@key`, `@shareable` and `@external` is refused where it is used, never
/// where it is imported, because `async-graphql` imports a fixed list whatever the schema uses.
#[derive(Debug, Default, Clone, Copy)]
pub struct AsyncGraphQlSubgraphParser;

impl SubgraphSchemaParser for AsyncGraphQlSubgraphParser {
    fn parse(&self, subgraph: SubgraphName, sdl: &str) -> Result<SubgraphSchema, InvalidSubgraph> {
        let document = parse_document(sdl)?;
        let schemas: Vec<&SchemaDefinition> = document
            .definitions
            .iter()
            .filter_map(|definition| match definition {
                TypeSystemDefinition::Schema(schema) => Some(&schema.node),
                TypeSystemDefinition::Type(_) | TypeSystemDefinition::Directive(_) => None,
            })
            .collect();
        let Some(link) = schemas.iter().copied().find_map(FederationLink::of) else {
            return Err(InvalidSubgraph::NotFederationV2 { subgraph });
        };
        let mut builder = Builder {
            subgraph,
            link,
            roots: RootTypes::default(),
            types: BTreeMap::new(),
        };
        for schema in schemas {
            builder.add_schema(schema)?;
        }
        for definition in &document.definitions {
            if let TypeSystemDefinition::Type(definition) = definition {
                builder.add_type(definition)?;
            }
        }
        Ok(SubgraphSchema {
            name: builder.subgraph,
            roots: builder.roots,
            types: builder.types,
        })
    }
}

/// The federation `@link` of a schema: the namespace prefix and the renamed imports.
struct FederationLink {
    /// `federation__`, or the `as` argument of the link followed by `__`.
    prefix: String,
    /// The local names of renamed directive imports with their federation names.
    renames: BTreeMap<String, String>,
}

impl FederationLink {
    fn of(schema: &SchemaDefinition) -> Option<Self> {
        schema
            .directives
            .iter()
            .map(|directive| &directive.node)
            .find(|directive| {
                directive.name.node == "link"
                    && string_argument(directive, "url").is_some_and(is_federation_v2)
            })
            .map(|link| Self {
                prefix: format!("{}__", string_argument(link, "as").unwrap_or("federation")),
                renames: renames(link),
            })
    }

    /// The federation name of a directive name of the document.
    fn canonical<'a>(&'a self, name: &'a str) -> &'a str {
        name.strip_prefix(self.prefix.as_str())
            .or_else(|| self.renames.get(name).map(String::as_str))
            .unwrap_or(name)
    }
}

fn is_federation_v2(url: &str) -> bool {
    url.strip_prefix(FEDERATION_V2)
        .is_some_and(|minor| !minor.is_empty() && minor.bytes().all(|byte| byte.is_ascii_digit()))
}

fn string_argument<'a>(directive: &'a ConstDirective, name: &str) -> Option<&'a str> {
    match directive.get_argument(name).map(|value| &value.node) {
        Some(Value::String(value)) => Some(value),
        _ => None,
    }
}

/// The `{name: "@x", as: "@y"}` entries of the `import` list as `y` → `x`.
fn renames(link: &ConstDirective) -> BTreeMap<String, String> {
    let Some(Value::List(imports)) = link.get_argument("import").map(|value| &value.node) else {
        return BTreeMap::new();
    };
    imports
        .iter()
        .filter_map(|import| {
            let Value::Object(import) = import else {
                return None;
            };
            let name = directive_name(import.get("name")?)?;
            let local = directive_name(import.get("as")?)?;
            Some((local.to_owned(), name.to_owned()))
        })
        .collect()
}

fn directive_name(value: &Value) -> Option<&str> {
    let Value::String(value) = value else {
        return None;
    };
    value.strip_prefix('@')
}

/// The supported federation directives found on one element.
#[derive(Default)]
struct Marks {
    keys: Vec<EntityKey>,
    shareable: bool,
    external: bool,
}

struct Builder {
    subgraph: SubgraphName,
    link: FederationLink,
    roots: RootTypes,
    types: BTreeMap<String, SubgraphType>,
}

impl Builder {
    fn add_schema(&mut self, schema: &SchemaDefinition) -> Result<(), InvalidSubgraph> {
        self.marks(&schema.directives, "schema")?;
        if let Some(root) = &schema.query {
            self.roots.query = root.node.to_string();
        }
        if let Some(root) = &schema.mutation {
            self.roots.mutation = root.node.to_string();
        }
        if let Some(root) = &schema.subscription {
            self.roots.subscription = root.node.to_string();
        }
        Ok(())
    }

    fn add_type(&mut self, definition: &Positioned<TypeDefinition>) -> Result<(), InvalidSubgraph> {
        let node = &definition.node;
        let name = node.name.node.as_str();
        if self.is_built_in(name) {
            return Ok(());
        }
        let marks = self.marks(&node.directives, name)?;
        let mut parsed = self.shape(name, &node.kind, &marks)?;
        parsed.keys = marks.keys;
        self.insert(name, parsed, definition.pos)
    }

    fn is_built_in(&self, name: &str) -> bool {
        BUILT_IN_TYPES.contains(&name)
            || name.starts_with("link__")
            || name.starts_with(self.link.prefix.as_str())
    }

    /// The kind and the members, fields or values of a definition.
    fn shape(
        &self,
        name: &str,
        kind: &TypeKind,
        marks: &Marks,
    ) -> Result<SubgraphType, InvalidSubgraph> {
        Ok(match kind {
            TypeKind::Scalar => SubgraphType::new(SubgraphTypeKind::Scalar),
            TypeKind::Object(object) => SubgraphType {
                implements: names(&object.implements),
                fields: self.fields(name, &object.fields, marks)?,
                ..SubgraphType::new(SubgraphTypeKind::Object)
            },
            TypeKind::Interface(interface) => SubgraphType {
                implements: names(&interface.implements),
                fields: self.fields(name, &interface.fields, marks)?,
                ..SubgraphType::new(SubgraphTypeKind::Interface)
            },
            TypeKind::Union(union) => SubgraphType {
                members: names(&union.members),
                ..SubgraphType::new(SubgraphTypeKind::Union)
            },
            TypeKind::Enum(values) => SubgraphType {
                members: self.enum_values(name, &values.values)?,
                ..SubgraphType::new(SubgraphTypeKind::Enum)
            },
            TypeKind::InputObject(input) => SubgraphType {
                input_fields: input
                    .fields
                    .iter()
                    .map(|field| {
                        let coordinate = format!("{name}.{}", field.node.name.node);
                        self.input_value(&coordinate, &field.node)
                    })
                    .collect::<Result<_, _>>()?,
                ..SubgraphType::new(SubgraphTypeKind::InputObject)
            },
        })
    }

    /// Adds a definition, or merges an extension into the type of the same name.
    fn insert(
        &mut self,
        name: &str,
        parsed: SubgraphType,
        pos: Pos,
    ) -> Result<(), InvalidSubgraph> {
        match self.types.entry(name.to_owned()) {
            Entry::Vacant(entry) => {
                entry.insert(parsed);
            }
            Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                if existing.kind != parsed.kind {
                    return Err(malformed(
                        format!("The type {name} is defined with two kinds."),
                        pos,
                    )
                    .into());
                }
                existing.implements.extend(parsed.implements);
                existing.fields.extend(parsed.fields);
                existing.input_fields.extend(parsed.input_fields);
                existing.members.extend(parsed.members);
                existing.keys.extend(parsed.keys);
            }
        }
        Ok(())
    }

    /// The fields of an object or interface without the built-in root fields; the type's
    /// `@shareable` and `@external` mark each of them.
    fn fields(
        &self,
        type_name: &str,
        fields: &[Positioned<FieldDefinition>],
        type_marks: &Marks,
    ) -> Result<Vec<SubgraphField>, InvalidSubgraph> {
        let query_root = type_name == self.roots.query;
        fields
            .iter()
            .map(|field| &field.node)
            .filter(|field| {
                !(query_root && BUILT_IN_ROOT_FIELDS.contains(&field.name.node.as_str()))
            })
            .map(|field| self.field(type_name, field, type_marks))
            .collect()
    }

    fn field(
        &self,
        type_name: &str,
        field: &FieldDefinition,
        type_marks: &Marks,
    ) -> Result<SubgraphField, InvalidSubgraph> {
        let coordinate = format!("{type_name}.{}", field.name.node);
        let marks = self.marks(&field.directives, &coordinate)?;
        let arguments = field
            .arguments
            .iter()
            .map(|argument| {
                let argument_coordinate = format!("{coordinate}({}:)", argument.node.name.node);
                self.input_value(&argument_coordinate, &argument.node)
            })
            .collect::<Result<_, _>>()?;
        Ok(SubgraphField {
            name: field.name.node.to_string(),
            type_ref: field.ty.node.to_string(),
            arguments,
            shareable: marks.shareable || type_marks.shareable,
            external: marks.external || type_marks.external,
        })
    }

    fn input_value(
        &self,
        coordinate: &str,
        value: &InputValueDefinition,
    ) -> Result<SubgraphInputValue, InvalidSubgraph> {
        self.marks(&value.directives, coordinate)?;
        Ok(SubgraphInputValue {
            name: value.name.node.to_string(),
            type_ref: value.ty.node.to_string(),
            default_value: value
                .default_value
                .as_ref()
                .map(|default| default.node.to_string()),
        })
    }

    fn enum_values(
        &self,
        type_name: &str,
        values: &[Positioned<EnumValueDefinition>],
    ) -> Result<Vec<String>, InvalidSubgraph> {
        values
            .iter()
            .map(|value| {
                let name = value.node.value.node.to_string();
                self.marks(&value.node.directives, &format!("{type_name}.{name}"))?;
                Ok(name)
            })
            .collect()
    }

    /// The supported federation directives of an element; an unsupported one is refused with the
    /// element's coordinate, and a directive that is no federation directive is left alone.
    fn marks(
        &self,
        directives: &[Positioned<ConstDirective>],
        coordinate: &str,
    ) -> Result<Marks, InvalidSubgraph> {
        let mut marks = Marks::default();
        for directive in directives {
            match self.link.canonical(directive.node.name.node.as_str()) {
                "key" => marks.keys.push(entity_key(directive)?),
                "shareable" => marks.shareable = true,
                "external" => marks.external = true,
                name if UNSUPPORTED.contains(&name) => {
                    return Err(InvalidSubgraph::UnsupportedDirective {
                        subgraph: self.subgraph.clone(),
                        coordinate: coordinate.to_owned(),
                        directive: name.to_owned(),
                    });
                }
                _ => {}
            }
        }
        Ok(marks)
    }
}

fn names(values: &[Positioned<async_graphql::Name>]) -> Vec<String> {
    values.iter().map(|value| value.node.to_string()).collect()
}

/// The field set and the `resolvable` flag of a `@key`.
fn entity_key(directive: &Positioned<ConstDirective>) -> Result<EntityKey, InvalidSpec> {
    let fields = string_argument(&directive.node, "fields")
        .map(|fields| fields.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|fields| !fields.is_empty())
        .ok_or_else(|| {
            malformed(
                "The directive @key needs a non-empty string argument fields.".to_owned(),
                directive.pos,
            )
        })?;
    let resolvable = match directive
        .node
        .get_argument("resolvable")
        .map(|value| &value.node)
    {
        None => true,
        Some(Value::Boolean(resolvable)) => *resolvable,
        Some(_) => {
            return Err(malformed(
                "The argument resolvable of the directive @key must be a boolean.".to_owned(),
                directive.pos,
            ));
        }
    };
    Ok(EntityKey { fields, resolvable })
}

#[cfg(test)]
mod tests;
