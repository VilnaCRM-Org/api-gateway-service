//! The precompute of the plans of trusted documents (Story 8.2 of issue #27, FR-23, FR-25,
//! NFR-18).
//!
//! A persisted query of a federated route is resolved to its trusted document with the request's
//! `operationName`, and planned under exactly those operations (Story 7.5). A plan precomputed for
//! a document is therefore stored under every operation a request may select from it
//! ([`operation_names`]): without a name when the document holds one operation, and under the name
//! of every named operation, so that the first request finds it whether its client sends the
//! name or not. A batch of several persisted queries is planned as one key on its first request.
//!
//! The precompute runs off the request path and is charged to no subject's parse budget: no
//! request caused it, and the work is bounded by the documents an administrator registered and
//! by the capacity of the plan cache. It keeps the security properties of a plan computed for a
//! request: the analysis is the same, a refused plan is cached as refused, and an analysis that
//! refuses the document caches nothing. The marks of the catalogues are resolved on the first
//! request of each snapshot, as for any cached plan.

use async_graphql::parser::parse_query;
use async_graphql::parser::types::DocumentOperations;

/// What precomputing the plan of one operation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precomputed {
    /// The plan was computed and cached; a refused plan included.
    Planned,
    /// The cache already held the plan, which was left as it was.
    Cached,
    /// The analysis refused the operation, so nothing was cached: a request with it is refused
    /// when it arrives, as before.
    Refused,
    /// No plan can be precomputed: the authorizer has no analyzer or no plan cache, or the
    /// snapshot holds no supergraph that makes a graph.
    Skipped,
}

/// The operation names a request may select from `document`, in order: `None` when the document
/// holds exactly one operation, then the name of every named operation; nothing when the document
/// does not parse.
#[must_use]
pub fn operation_names(document: &str) -> Vec<Option<String>> {
    let Ok(parsed) = parse_query(document) else {
        return Vec::new();
    };
    match parsed.operations {
        DocumentOperations::Single(_anonymous) => vec![None],
        DocumentOperations::Multiple(operations) => {
            let mut names: Vec<String> = operations.keys().map(ToString::to_string).collect();
            names.sort();
            let anonymous = (names.len() == 1).then_some(None);
            anonymous
                .into_iter()
                .chain(names.into_iter().map(Some))
                .collect()
        }
    }
}
