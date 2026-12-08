//! The fixed definitions of the `link` v1.0 and `join` v0.3 specifications that every supergraph
//! carries.

/// The `@link` directives of the schema definition.
pub(super) const SCHEMA_LINKS: &str = "schema\n  \
    @link(url: \"https://specs.apollo.dev/link/v1.0\")\n  \
    @link(url: \"https://specs.apollo.dev/join/v0.3\", for: EXECUTION)";

/// The directive definitions of `join` v0.3 and `link` v1.0, and the scalar `join__FieldSet`.
pub(super) const DIRECTIVES: &str = "\
directive @join__enumValue(graph: join__Graph!) repeatable on ENUM_VALUE

directive @join__field(graph: join__Graph, requires: join__FieldSet, provides: join__FieldSet, \
type: String, external: Boolean, override: String, usedOverridden: Boolean) repeatable on \
FIELD_DEFINITION | INPUT_FIELD_DEFINITION

directive @join__graph(name: String!, url: String!) on ENUM_VALUE

directive @join__implements(graph: join__Graph!, interface: String!) repeatable on OBJECT | \
INTERFACE

directive @join__type(graph: join__Graph!, key: join__FieldSet, extension: Boolean! = false, \
resolvable: Boolean! = true, isInterfaceObject: Boolean! = false) repeatable on OBJECT | \
INTERFACE | UNION | ENUM | INPUT_OBJECT | SCALAR

directive @join__unionMember(graph: join__Graph!, member: String!) repeatable on UNION

directive @link(url: String, as: String, for: link__Purpose, import: [link__Import]) repeatable \
on SCHEMA

scalar join__FieldSet";

/// The types of `link` v1.0.
pub(super) const LINK_TYPES: &str = "\
scalar link__Import

enum link__Purpose {
  SECURITY
  EXECUTION
}";
