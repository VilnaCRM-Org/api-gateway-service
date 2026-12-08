//! The `async-graphql` adapter of the [`GraphQlDocumentAnalyzer`] port.

mod limits;
mod resolution;
mod validation;

use async_graphql::parser::Positioned;
use async_graphql::parser::parse_query;
use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, OperationDefinition, OperationType,
};
use iam_domain::{
    AnalyzedDocument, DocumentLimits, DocumentRefusal, GraphQlDocumentAnalyzer, GraphQlTypeGraph,
    LimitKind,
};

use super::schema_parser::nesting_crossing;

/// The deepest nesting of `[`, `{` and `(` the recursive parser is given; deeper text is refused
/// as over the depth limit before parsing, because the byte limit alone does not bound the
/// parser's stack depth.
const MAX_NESTING: usize = 64;

/// Analyses documents with the parser of `async-graphql`.
///
/// The byte, nesting, fragment, alias, field and depth limits are checked before a field is
/// resolved against the type graph. The analysis of a federated route
/// ([`Self::analyze_federated`]) also carries what the router's validation still needs from
/// argument definitions, when the analysis vouches for the rest of it (module `validation`).
#[derive(Debug, Default, Clone, Copy)]
pub struct AsyncGraphQlDocumentAnalyzer;

impl AsyncGraphQlDocumentAnalyzer {
    /// [`GraphQlDocumentAnalyzer::analyze`] for a federated route, whose operation may bypass the
    /// router (FR-26): the analysed document also carries what the router's validation leaves to
    /// the argument definitions of the supergraph, when the analysis vouches for the rest of it.
    /// Only the bypass reads it, so the analyses of a GraphQL route and of the decision API never
    /// pay for that walk (NFR-20).
    ///
    /// # Errors
    ///
    /// The refusals of [`GraphQlDocumentAnalyzer::analyze`].
    pub fn analyze_federated(
        document: &str,
        operation_name: Option<&str>,
        graph: &GraphQlTypeGraph,
        limits: &DocumentLimits,
    ) -> Result<AnalyzedDocument, DocumentRefusal> {
        analyze(document, operation_name, graph, limits, true)
    }
}

impl GraphQlDocumentAnalyzer for AsyncGraphQlDocumentAnalyzer {
    fn analyze(
        &self,
        document: &str,
        operation_name: Option<&str>,
        graph: &GraphQlTypeGraph,
        limits: &DocumentLimits,
    ) -> Result<AnalyzedDocument, DocumentRefusal> {
        analyze(document, operation_name, graph, limits, false)
    }

    fn check_executable(
        &self,
        document: &str,
        limits: &DocumentLimits,
    ) -> Result<(), DocumentRefusal> {
        check_text(document, limits)?;
        let Ok(parsed) = parse_query(document) else {
            return Err(DocumentRefusal::MalformedOperation);
        };
        limits::check_counts(&parsed, limits)?;
        parsed
            .operations
            .iter()
            .try_for_each(|(_, operation)| limits::check_depth(&parsed, &operation.node, limits))
    }
}

/// Whether the operation a request runs from `document` is a subscription; `false` when the text
/// nests past the parser bound of 64 levels, does not parse or names no single operation, which
/// stay malformed.
///
/// A federated route serves no subscription (Story 5.4 of issue #27), so it refuses one as an
/// unknown operation also when its supergraph has no subscription root to resolve it against.
#[must_use]
pub fn selects_subscription(document: &str, operation_name: Option<&str>) -> bool {
    if nesting_crossing(document, MAX_NESTING).is_some() {
        return false;
    }
    parse_query(document).is_ok_and(|parsed| {
        select_operation(&parsed, operation_name)
            .is_ok_and(|operation| operation.node.ty == OperationType::Subscription)
    })
}

/// The analysis of `document`, with what the router's validation still needs when `federated`
/// asks for it and the analysis vouches for the rest.
fn analyze(
    document: &str,
    operation_name: Option<&str>,
    graph: &GraphQlTypeGraph,
    limits: &DocumentLimits,
    federated: bool,
) -> Result<AnalyzedDocument, DocumentRefusal> {
    check_text(document, limits)?;
    let Ok(parsed) = parse_query(document) else {
        return Err(DocumentRefusal::MalformedOperation);
    };
    limits::check_counts(&parsed, limits)?;
    let operation = select_operation(&parsed, operation_name)?;
    limits::check_depth(&parsed, &operation.node, limits)?;
    let analyzed = resolution::resolve(&parsed, &operation.node, graph)?;
    if !federated {
        return Ok(analyzed);
    }
    Ok(match validation::pending(&parsed, &operation.node, graph) {
        Some(pending) => analyzed.with_pending_validation(pending),
        None => analyzed,
    })
}

/// Refuses text over the byte limit or nested past [`MAX_NESTING`].
fn check_text(document: &str, limits: &DocumentLimits) -> Result<(), DocumentRefusal> {
    if document.len() > limits.bytes {
        return Err(DocumentRefusal::LimitsExceeded(LimitKind::Bytes));
    }
    if nesting_crossing(document, MAX_NESTING).is_some() {
        return Err(DocumentRefusal::LimitsExceeded(LimitKind::Depth));
    }
    Ok(())
}

/// The operation the request runs: the named one, or the only one of an unnamed request.
fn select_operation<'a>(
    document: &'a ExecutableDocument,
    operation_name: Option<&str>,
) -> Result<&'a Positioned<OperationDefinition>, DocumentRefusal> {
    match (&document.operations, operation_name) {
        (DocumentOperations::Single(operation), None) => Some(operation),
        (DocumentOperations::Multiple(operations), Some(name)) => operations.get(name),
        (DocumentOperations::Multiple(operations), None) if operations.len() == 1 => {
            operations.values().next()
        }
        _ => None,
    }
    .ok_or(DocumentRefusal::MalformedOperation)
}

#[cfg(test)]
mod tests;
