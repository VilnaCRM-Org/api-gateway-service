//! The merged `OpenAPI` document of a docs host (ADR 0033).
//!
//! The documents of the services the gateway routes to, with their components prefixed, their
//! schemas normalised to `OpenAPI` 3.1 and their operations assembled into one document.

pub mod component_prefixer;
pub mod merged_document_assembler;
pub mod schema_normalizer;
