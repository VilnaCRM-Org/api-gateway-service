//! Subgraph SDL documents, versions and doubles that the tests of the supergraph composition and of
//! the commands that run it share.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeStatement, ContentHash, FederationStatement, GraphQlSpec, GraphQlSpecContent,
    GraphQlSpecParts, GraphQlSpecRepository, GraphQlSpecStatement, IamChange, ServiceName, SpecId,
    SpecStatus, SubgraphRegistration, SupergraphActivation,
};
use shared_application::http::CompositionFailure;
use shared_domain::Uuid;
use test_support::federation::{FakeSubgraphRegistrationRepository, LengthHasher};
use test_support::graphql_spec::type_graph_fixture;

use crate::compose_supergraph::{ComposeSupergraph, CompositionPorts};
use crate::error::IamError;
use crate::graphql::AsyncGraphQlSubgraphParser;

/// A subgraph of IAM's shape: the entity `Role` keyed by `id`.
pub(crate) const IAM_SDL: &str = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  roles: [Role!]!\n}\n\ntype Role @key(fields: \"id\") {\n  id: ID!\n  name: String!\n}\n";

/// The stub subgraph of `config/federation/stub-subgraph.graphql`: it references `Role` by its
/// `id` key and composes with [`IAM_SDL`].
pub(crate) const STUB_SDL: &str = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"id\", resolvable: false) {\n  id: ID!\n}\n";

/// A later stub version that adds `Project.code` and still composes with [`IAM_SDL`].
pub(crate) const STUB_WITH_CODE_SDL: &str = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n  code: String!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"id\", resolvable: false) {\n  id: ID!\n}\n";

/// A stub version whose `Role` key differs from the key of [`IAM_SDL`]: `KEY_MISMATCH`.
pub(crate) const STUB_KEY_MISMATCH_SDL: &str = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"name\", resolvable: false) {\n  name: String!\n}\n";

/// The routing URL of a registered service.
pub(crate) fn routing_url(service: &str) -> String {
    format!("http://{service}:4000/graphql")
}

/// The registration of `service` with [`routing_url`].
pub(crate) fn registration(service: &str) -> SubgraphRegistration {
    SubgraphRegistration::register(
        ServiceName::new(service).unwrap(),
        &routing_url(service),
        SystemTime::UNIX_EPOCH,
    )
    .unwrap()
}

/// The identifier of the version `number`.
pub(crate) fn version_id(number: u8) -> SpecId {
    SpecId::parse(&format!("0190f2a8-7b3c-7d4e-8f13-1234567890{number:02x}")).unwrap()
}

/// The version `number` of `service` in `status` with `sdl`, activated `minute` minutes after the
/// epoch when it is not a draft.
pub(crate) fn version(
    service: &str,
    number: u8,
    status: SpecStatus,
    minute: u64,
    sdl: &str,
) -> GraphQlSpecStatement {
    let at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_mins(minute))
        .unwrap();
    let spec = GraphQlSpec::restore(GraphQlSpecParts {
        id: version_id(number),
        content: GraphQlSpecContent {
            service: ServiceName::new(service).unwrap(),
            content_hash: ContentHash::new(&[number; 32]).unwrap(),
            type_graph: type_graph_fixture(),
        },
        status,
        uploaded_by: ActorRef::User(Uuid::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ab").unwrap()),
        created_at: SystemTime::UNIX_EPOCH,
        activated_at: (status != SpecStatus::Draft).then_some(at),
        retired_at: None,
    });
    GraphQlSpecStatement::insert(&spec, sdl.to_owned())
}

/// A registration repository that holds the registrations of `services`.
pub(crate) fn registrations(services: &[&str]) -> Arc<FakeSubgraphRegistrationRepository> {
    let repository = FakeSubgraphRegistrationRepository::new();
    for service in services {
        repository.save(registration(service));
    }
    Arc::new(repository)
}

/// The composition over `specs` and `registrations` with the async-graphql parser and the length
/// hasher.
pub(crate) fn composition(
    specs: Arc<dyn GraphQlSpecRepository>,
    registrations: Arc<FakeSubgraphRegistrationRepository>,
) -> Arc<ComposeSupergraph> {
    Arc::new(ComposeSupergraph::new(CompositionPorts {
        registrations,
        specs,
        parser: Arc::new(AsyncGraphQlSubgraphParser),
        hasher: Arc::new(LengthHasher),
    }))
}

/// The supergraph that `statement` activates, when it activates one.
pub(crate) fn activated(statement: &ChangeStatement) -> Option<&SupergraphActivation> {
    if let ChangeStatement::SaveFederation(federation) = statement
        && let FederationStatement::ActivateSupergraph(activation) = federation.as_ref()
    {
        Some(activation)
    } else {
        None
    }
}

/// The supergraph that the last statement of `change` activates, when it activates one.
pub(crate) fn activated_by(change: &IamChange) -> Option<&SupergraphActivation> {
    change.parts().statements.last().and_then(activated)
}

/// The refusal of a composition whose `Role` keys differ, as a use case reports it.
pub(crate) fn composition_refused() -> IamError {
    IamError::CompositionFailed(vec![CompositionFailure {
        code: "KEY_MISMATCH".to_owned(),
        coordinate: "Role".to_owned(),
        subgraphs: vec!["iam".to_owned(), "stub".to_owned()],
        message: "The entity Role has different key field sets in the subgraphs iam, stub."
            .to_owned(),
    }])
}
