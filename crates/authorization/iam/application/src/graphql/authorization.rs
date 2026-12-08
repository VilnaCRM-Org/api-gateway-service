//! The authorization of IAM's own GraphQL fields (FR-1, FR-4): the same rule as the REST operations.
//!
//! [`IamAuthorizationExtension`] is an `async-graphql` extension. Before a request executes it
//! reads the operation the document selects and collects the root fields that IAM owns (the rows
//! of [`OperationRules::graphql`]). A document that selects none is the template's and passes
//! untouched. A document that selects one needs a [`Principal`] (`UNAUTHENTICATED` without one) and
//! the keys of the row of every IAM root field (`FORBIDDEN` for a caller that lacks one, with the
//! refusal offered to the audit log by the [`IamAccessGuard`]). The caller rule of the decision
//! fields (FR-12) needs the target service of each check, so the extension reads it from the
//! arguments of the selected `validateAccess` and `validateAccessBatch` fields, through the
//! variables of the request (a variable that the request leaves out takes the default of its
//! definition). An argument that still does not resolve, and a check that names no service, stand
//! for no service at all, so only `iam:validate:*` admits the request (fail closed).
//!
//! The extension also hands a `CallerRuleCheck` to the execution of the request, so that the
//! resolvers of the decision fields repeat the caller rule on the input they coerced.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextPrepareRequest,
};
use async_graphql::parser::parse_query;
use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, Field, OperationDefinition, OperationType, Selection,
    SelectionSet,
};
use async_graphql::{Name, Request, ServerError, ServerResult, Value, Variables};
use async_trait::async_trait;
use tokio::sync::OnceCell;

use crate::caller_rule::{UNREADABLE_SERVICE, target_services};
use crate::error::IamError;
use crate::graphql::iam_problem_to_graphql_error;
use crate::iam_access_guard::{GraphQlOperationRequest, IamAccessGuard};
use crate::operation_rules::OperationRules;
use crate::principal::Principal;
use shared_application::http::Problem;

/// Authorizes the callers of the GraphQL fields that IAM owns.
#[derive(Debug, Clone)]
pub struct IamAuthorizationExtension {
    guard: Arc<IamAccessGuard>,
}

impl IamAuthorizationExtension {
    /// An extension that decides with `guard`.
    #[must_use]
    pub const fn new(guard: Arc<IamAccessGuard>) -> Self {
        Self { guard }
    }
}

impl ExtensionFactory for IamAuthorizationExtension {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Authorizer {
            guard: Arc::clone(&self.guard),
        })
    }
}

/// The request id of the HTTP request that carries a GraphQL document, kept in the request data so
/// that the refusals the authorization offers to the audit log name it (FR-49).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlRequestId(String);

impl GraphQlRequestId {
    /// The request with `id` in its data; a request without an id stays as it is.
    #[must_use]
    pub fn attach(request: Request, id: Option<&str>) -> Request {
        match id {
            Some(id) => request.data(Self(id.to_owned())),
            None => request,
        }
    }

    /// The id as text.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// The id the executed request carries, if the transport put one in.
    pub(crate) fn of(request: &Request) -> Option<&str> {
        request
            .data
            .get(&std::any::TypeId::of::<Self>())
            .and_then(|data| data.downcast_ref::<Self>())
            .map(|id| id.0.as_str())
    }
}

/// The caller rule of the decision fields (FR-12), handed to the execution of a request by
/// [`IamAuthorizationExtension`] so that the resolver of `validateAccess` and
/// `validateAccessBatch` can decide it again on the input it coerced.
///
/// A schema without the extension carries none, and the resolvers refuse such a request. The
/// extension builds one check per request, so the entity-read decision it keeps holds for that
/// request only.
#[derive(Debug, Clone)]
pub(crate) struct CallerRuleCheck {
    guard: Arc<IamAccessGuard>,
    /// The decision of the entity reads of the request, made by the first of them.
    entity_read: Arc<OnceCell<Result<(), Problem>>>,
}

impl CallerRuleCheck {
    /// A check that decides with `guard`.
    #[must_use]
    pub(crate) fn new(guard: Arc<IamAccessGuard>) -> Self {
        Self {
            guard,
            entity_read: Arc::default(),
        }
    }

    /// Lets `principal` read the entities of the request when the row of `coordinate` admits it,
    /// deciding once for every representation of every `_entities` field of the request: the
    /// first read decides (and offers a refusal to the audit log), the concurrent and later reads
    /// wait for that decision and share it. Every entity read of a request names the same
    /// coordinate, the read rule of the one entity type.
    ///
    /// # Errors
    ///
    /// The problem of the refusal, as [`Self::enforce`] gives it.
    pub(crate) async fn enforce_entity_read(
        &self,
        principal: &Principal,
        coordinate: &str,
        request_id: Option<&str>,
    ) -> Result<(), Problem> {
        self.entity_read
            .get_or_init(|| self.decide_entity_read(principal, coordinate, request_id))
            .await
            .clone()
    }

    /// The decision of [`Self::enforce_entity_read`].
    async fn decide_entity_read(
        &self,
        principal: &Principal,
        coordinate: &str,
        request_id: Option<&str>,
    ) -> Result<(), Problem> {
        self.enforce(principal, coordinate, &[], request_id)
            .await
            .map_err(Problem::from)
    }

    /// Lets `principal` through when the row of `coordinate` admits it for every service of
    /// `services`.
    ///
    /// # Errors
    ///
    /// [`IamError::Forbidden`] when the caller holds neither `iam:validate:*` nor the key of each
    /// service (the refusal is offered to the audit log), and [`IamError::Storage`] when the
    /// policy cannot be read.
    pub(crate) async fn enforce(
        &self,
        principal: &Principal,
        coordinate: &str,
        services: &[String],
        request_id: Option<&str>,
    ) -> Result<(), IamError> {
        let selected = GraphQlOperationRequest {
            coordinates: &[coordinate.to_owned()],
            services,
            request_id,
        };
        self.guard.authorize_graphql(principal, &selected).await
    }
}

/// The extension of one request.
struct Authorizer {
    guard: Arc<IamAccessGuard>,
}

#[async_trait]
impl Extension for Authorizer {
    async fn prepare_request(
        &self,
        ctx: &ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'_>,
    ) -> ServerResult<Request> {
        self.prepare(ctx, request, next).await
    }
}

impl Authorizer {
    async fn prepare(
        &self,
        ctx: &ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'_>,
    ) -> ServerResult<Request> {
        self.authorize(&request).await.map_err(refusal)?;
        let request = request.data(CallerRuleCheck::new(Arc::clone(&self.guard)));
        next.run(ctx, request).await
    }

    /// Lets the request through unless it selects IAM fields its caller may not use.
    async fn authorize(&self, request: &Request) -> Result<(), IamError> {
        let Selected {
            coordinates,
            services,
        } = selected_fields(request);
        if coordinates.is_empty() {
            return Ok(());
        }
        let principal = caller(request).ok_or(IamError::Unauthenticated)?;
        let selected = GraphQlOperationRequest {
            coordinates: &coordinates,
            services: &services,
            request_id: GraphQlRequestId::of(request),
        };
        self.guard.authorize_graphql(principal, &selected).await
    }
}

/// The GraphQL error of a refusal, as the resolvers give it.
fn refusal(error: IamError) -> ServerError {
    let error = iam_problem_to_graphql_error(Problem::from(error));
    ServerError {
        message: error.message,
        source: None,
        locations: Vec::new(),
        path: Vec::new(),
        extensions: error.extensions,
    }
}

/// The caller that the transport put into the request data: `Some` for a valid bearer token.
fn caller(request: &Request) -> Option<&Principal> {
    request
        .data
        .get(&std::any::TypeId::of::<Option<Principal>>())
        .and_then(|data| data.downcast_ref::<Option<Principal>>())
        .and_then(Option::as_ref)
}

/// What a request selects of IAM's root fields.
struct Selected {
    /// The coordinates of the IAM root fields, in order and without repeats.
    coordinates: Vec<String>,
    /// The target services that the arguments of the decision fields name.
    services: Vec<String>,
}

/// The IAM root fields that the request's operations select, and the services their arguments
/// name. A document that does not parse selects none: execution refuses it.
fn selected_fields(request: &Request) -> Selected {
    let Ok(document) = parse_query(&request.query) else {
        return Selected {
            coordinates: Vec::new(),
            services: Vec::new(),
        };
    };
    let mut found = Found::default();
    for operation in operations(&document, request.operation_name.as_deref()) {
        collect_operation(&document, operation, &request.variables, &mut found);
    }
    Selected {
        coordinates: found.coordinates.into_iter().collect(),
        services: found.services.into_iter().collect(),
    }
}

/// The coordinates and services found so far.
#[derive(Default)]
struct Found {
    coordinates: BTreeSet<String>,
    services: BTreeSet<String>,
}

/// The operations a request may run: the only one of a document, the named one, or every one when
/// the name selects none, so that a request that execution will refuse is still checked.
fn operations<'doc>(
    document: &'doc ExecutableDocument,
    name: Option<&str>,
) -> Vec<&'doc OperationDefinition> {
    match &document.operations {
        DocumentOperations::Single(operation) => vec![&operation.node],
        DocumentOperations::Multiple(all) => {
            let named = name.and_then(|name| all.get(name));
            named.map_or_else(
                || all.values().map(|operation| &operation.node).collect(),
                |operation| vec![&operation.node],
            )
        }
    }
}

/// Adds the IAM coordinates of the root fields of `operation`.
fn collect_operation(
    document: &ExecutableDocument,
    operation: &OperationDefinition,
    variables: &Variables,
    found: &mut Found,
) {
    let root = match operation.ty {
        OperationType::Query => "Query",
        OperationType::Mutation => "Mutation",
        OperationType::Subscription => return,
    };
    let mut scan = Scan {
        document,
        root,
        variables,
        defaults: operation
            .variable_definitions
            .iter()
            .filter_map(|definition| {
                let default = definition.node.default_value.as_ref()?;
                Some((definition.node.name.node.clone(), default.node.clone()))
            })
            .collect(),
        visited: BTreeSet::new(),
    };
    scan.selection_set(&operation.selection_set.node, found);
}

/// The walk of the root selection sets of one operation.
struct Scan<'doc> {
    document: &'doc ExecutableDocument,
    root: &'doc str,
    variables: &'doc Variables,
    /// The defaults of the variable definitions of the operation.
    defaults: BTreeMap<Name, Value>,
    visited: BTreeSet<String>,
}

impl Scan<'_> {
    /// Walks a selection set of a root type through inline fragments and fragment spreads; a
    /// fragment is entered once, so a cycle ends.
    fn selection_set(&mut self, selection_set: &SelectionSet, found: &mut Found) {
        for selection in &selection_set.items {
            match &selection.node {
                Selection::Field(field) => self.field(&field.node, found),
                Selection::InlineFragment(fragment) => {
                    self.selection_set(&fragment.node.selection_set.node, found);
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    if let Some(fragment) = self.document.fragments.get(name)
                        && self.visited.insert(name.to_owned())
                    {
                        self.selection_set(&fragment.node.selection_set.node, found);
                    }
                }
            }
        }
    }

    /// Records a root field that IAM owns, with the services of its arguments.
    fn field(&self, field: &Field, found: &mut Found) {
        let coordinate = format!("{}.{}", self.root, field.name.node);
        let Some(rule) = OperationRules::find_graphql(&coordinate) else {
            return;
        };
        if let Some(caller_rule) = rule.requirement.caller_rule() {
            let (named, unresolved) = self.argument_services(field);
            if caller_rule.names_services() {
                found.services.extend(named);
            }
            if unresolved {
                found.services.insert(UNREADABLE_SERVICE.to_owned());
            }
        }
        found.coordinates.insert(coordinate);
    }

    /// The services that the arguments of `field` name, with the variables substituted (a variable
    /// the request leaves out takes its default), and whether an argument cannot be resolved. An
    /// unresolved argument stands for [`UNREADABLE_SERVICE`], which only `iam:validate:*` admits.
    fn argument_services(&self, field: &Field) -> (Vec<String>, bool) {
        let mut services = Vec::new();
        let mut unresolved = false;
        for (_name, argument) in &field.arguments {
            let resolved = argument.node.clone().into_const_with(|name| {
                self.variables
                    .get(&name)
                    .or_else(|| self.defaults.get(&name))
                    .cloned()
                    .ok_or(())
            });
            match resolved {
                Ok(value) => services.extend(target_services(&value)),
                Err(()) => unresolved = true,
            }
        }
        (services, unresolved)
    }
}

#[cfg(test)]
mod tests;
