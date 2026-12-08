//! The policy state: the keys of the state topic, the full state of each entity, the framing of the
//! records of one versioned transaction and the layout of a service catalogue in chunks (FR-70).
//!
//! The `OpenAPI` document a service publishes is laid out in chunks the same way (ADR 0033), and so
//! is the active supergraph (ADR 0034).

pub mod batch;
pub mod key;
pub mod layout;
pub mod model;
pub mod openapi_layout;
pub mod shadow;
pub mod supergraph;
mod text_chunks;

#[cfg(test)]
mod fakes;
