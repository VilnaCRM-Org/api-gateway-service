//! The doubles of the subgraph registration tests of the REST handlers and the GraphQL resolvers:
//! the IAM state over fake buses whose answers a test chooses, and what the buses were asked.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use iam_domain::{RoutingUrl, ServiceName, SubgraphRegistrationParts};
use shared_application::http::CompositionFailure;
use shared_domain::{CommandBus, QueryBus};
use test_support::bus::{FakeCommandBus, FakeQueryBus};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::request_digester::FakeRequestDigester;

use crate::command::register_subgraph::RegisterSubgraphCommand;
use crate::command::remove_subgraph::RemoveSubgraphCommand;
use crate::error::IamError;
use crate::fixtures::Refusal;
use crate::http::IamState;
use crate::query::get_subgraph::GetSubgraphQuery;
use crate::query::list_subgraphs::{ListSubgraphsQuery, SubgraphPage};

/// The service of the registration that the answers hold.
pub(crate) const SERVICE: &str = "stub";

/// The routing URL of the registration that the answers hold.
pub(crate) const ROUTING_URL: &str = "http://federation-stub:4001/graphql";

/// The stored registration of the answers.
pub(crate) fn stored() -> SubgraphRegistrationParts {
    SubgraphRegistrationParts {
        service: ServiceName::new(SERVICE).unwrap(),
        routing_url: RoutingUrl::new(ROUTING_URL).unwrap(),
        binding: None,
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
    }
}

/// The answers of the buses.
pub(crate) struct Answers {
    /// The answer of the read of one registration.
    pub read: Result<Option<SubgraphRegistrationParts>, Refusal>,
    /// The answer of the list.
    pub page: Result<SubgraphPage, Refusal>,
    /// The answer of the registration.
    pub register: Result<(), Refusal>,
    /// The answer of the removal.
    pub remove: Result<(), Refusal>,
}

impl Default for Answers {
    /// The stored registration, read back after every registration.
    fn default() -> Self {
        Self {
            read: Ok(Some(stored())),
            page: Ok(SubgraphPage {
                registrations: vec![stored()],
                next_after: Some(ServiceName::new(SERVICE).unwrap()),
            }),
            register: Ok(()),
            remove: Ok(()),
        }
    }
}

/// What the buses were asked.
#[derive(Default, Clone)]
pub(crate) struct Asked {
    /// The registrations.
    pub registrations: Arc<Mutex<Vec<RegisterSubgraphCommand>>>,
    /// The removals.
    pub removals: Arc<Mutex<Vec<RemoveSubgraphCommand>>>,
    /// The reads of one registration.
    pub reads: Arc<Mutex<Vec<GetSubgraphQuery>>>,
    /// The lists.
    pub lists: Arc<Mutex<Vec<ListSubgraphsQuery>>>,
}

fn push<T>(log: &Mutex<Vec<T>>, item: T) {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(item);
}

/// The IAM state over the doubles, with the doubles to read back.
pub(crate) fn scenario(
    answers: Answers,
) -> (IamState, Arc<FakeCommandBus>, Arc<FakeQueryBus>, Asked) {
    let asked = Asked::default();
    let Answers {
        read,
        page,
        register,
        remove,
    } = answers;
    let (registrations, removals) = (
        Arc::clone(&asked.registrations),
        Arc::clone(&asked.removals),
    );
    let commands = Arc::new(
        FakeCommandBus::handling(move |command: RegisterSubgraphCommand| {
            push(&registrations, command);
            register.map_err(|refusal| refusal())
        })
        .and_handling(move |command: RemoveSubgraphCommand| {
            push(&removals, command);
            remove.map_err(|refusal| refusal())
        }),
    );
    let (reads, lists) = (Arc::clone(&asked.reads), Arc::clone(&asked.lists));
    let queries = Arc::new(
        FakeQueryBus::answering(move |query: GetSubgraphQuery| {
            push(&reads, query);
            read.clone().map_err(|refusal| refusal())
        })
        .and_answering(move |query: ListSubgraphsQuery| {
            push(&lists, query);
            page.clone().map_err(|refusal| refusal())
        }),
    );
    let command_bus: Arc<dyn CommandBus> = Arc::<FakeCommandBus>::clone(&commands);
    let query_bus: Arc<dyn QueryBus> = Arc::<FakeQueryBus>::clone(&queries);
    let state = IamState {
        command_bus,
        query_bus,
        uuid_generator: Arc::new(SequenceUuidGenerator::starting_at(1)),
        clock: Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        request_digester: Arc::new(FakeRequestDigester),
    };
    (state, commands, queries, asked)
}

/// A refusal of the storage.
pub(crate) fn unavailable() -> IamError {
    IamError::Storage("storage down".into())
}

/// A composition that breaks the rule `KEY_MISMATCH` on `Role`.
pub(crate) fn composition_failed() -> IamError {
    IamError::CompositionFailed(vec![CompositionFailure {
        code: "KEY_MISMATCH".to_owned(),
        coordinate: "Role".to_owned(),
        subgraphs: vec!["iam".to_owned(), "stub".to_owned()],
        message: "The entity Role has different key field sets in the subgraphs iam, stub."
            .to_owned(),
    }])
}
