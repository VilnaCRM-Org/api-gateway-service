//! The doubles of the trusted-document tests of the REST handlers and the GraphQL resolvers: the
//! IAM state over fake buses whose answers a test chooses, and what the buses were asked.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use iam_domain::{DocumentHash, TrustedDocumentParts};
use shared_domain::{CommandBus, QueryBus};
use test_support::bus::{FakeCommandBus, FakeQueryBus};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::request_digester::FakeRequestDigester;
use test_support::trusted_document::trusted_document;

use crate::command::register_trusted_document::RegisterTrustedDocumentCommand;
use crate::command::remove_trusted_document::RemoveTrustedDocumentCommand;
use crate::error::IamError;
use crate::fixtures::Refusal;
use crate::http::IamState;
use crate::query::get_trusted_document::GetTrustedDocumentQuery;
use crate::query::list_trusted_documents::{ListTrustedDocumentsQuery, TrustedDocumentPage};

/// The hash of the document that the answers hold: 64 times `a`.
pub(crate) const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// The document that the answers hold.
pub(crate) const DOCUMENT: &str = "query Me { me { id } }";

/// The stored document of the answers.
pub(crate) fn stored() -> TrustedDocumentParts {
    trusted_document('a', "web-app", DOCUMENT).parts().clone()
}

/// The answers of the buses.
pub(crate) struct Answers {
    /// The answers of the reads of one document, in order; once used up, the stored document.
    pub reads: Vec<Result<Option<TrustedDocumentParts>, Refusal>>,
    /// The answer of the list.
    pub page: Result<TrustedDocumentPage, Refusal>,
    /// The answer of the registration.
    pub register: Result<(), Refusal>,
    /// The answer of the removal.
    pub remove: Result<(), Refusal>,
}

impl Default for Answers {
    /// A new document: unknown at the first read, stored at the read after the registration.
    fn default() -> Self {
        Self {
            reads: vec![Ok(None)],
            page: Ok(TrustedDocumentPage {
                documents: vec![stored()],
                next_after: Some(DocumentHash::new(HASH).unwrap()),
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
    pub registrations: Arc<Mutex<Vec<RegisterTrustedDocumentCommand>>>,
    /// The removals.
    pub removals: Arc<Mutex<Vec<RemoveTrustedDocumentCommand>>>,
    /// The lists.
    pub lists: Arc<Mutex<Vec<ListTrustedDocumentsQuery>>>,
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
        reads,
        page,
        register,
        remove,
    } = answers;
    let (registrations, removals) = (
        Arc::clone(&asked.registrations),
        Arc::clone(&asked.removals),
    );
    let commands = Arc::new(
        FakeCommandBus::handling(move |command: RegisterTrustedDocumentCommand| {
            push(&registrations, command);
            register.map_err(|refusal| refusal())
        })
        .and_handling(move |command: RemoveTrustedDocumentCommand| {
            push(&removals, command);
            remove.map_err(|refusal| refusal())
        }),
    );
    let reads = Mutex::new(VecDeque::from(reads));
    let lists = Arc::clone(&asked.lists);
    let queries = Arc::new(
        FakeQueryBus::answering(move |_query: GetTrustedDocumentQuery| {
            let next = reads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            next.unwrap_or_else(|| Ok(Some(stored())))
                .map_err(|refusal| refusal())
        })
        .and_answering(move |query: ListTrustedDocumentsQuery| {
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
