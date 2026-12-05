use std::time::SystemTime;

use super::*;
use crate::trusted_document::{ClientName, TrustedDocumentParts};
use crate::value_object::actor_ref::{ActorRef, SystemComponent};
use crate::value_object::content_hash::ContentHash;
use crate::value_object::service_name::ServiceName;

fn hash() -> DocumentHash {
    DocumentHash::new(&"0f".repeat(32)).unwrap()
}

#[test]
fn saving_and_removing_a_trusted_document_name_its_state_record() {
    let saved =
        FederationStatement::SaveTrustedDocument(TrustedDocument::restore(TrustedDocumentParts {
            hash: hash(),
            client_name: ClientName::new("web").unwrap(),
            document: "{ me { id } }".to_owned(),
            created_by: ActorRef::System(SystemComponent::Startup),
            created_at: SystemTime::UNIX_EPOCH,
        }));
    let removed = FederationStatement::RemoveTrustedDocument(hash());

    assert_eq!(saved.state_key(), StateKey::TrustedDocument(hash()));
    assert_eq!(removed.state_key(), StateKey::TrustedDocument(hash()));
}

#[test]
fn a_subgraph_write_and_an_activation_change_the_supergraph_manifest() {
    let registration = FederationStatement::SaveSubgraph(
        SubgraphRegistration::register(
            ServiceName::new("stub").unwrap(),
            "http://federation-stub:4001/graphql",
            SystemTime::UNIX_EPOCH,
        )
        .unwrap(),
    );
    let activation = FederationStatement::ActivateSupergraph(SupergraphActivation {
        content_hash: ContentHash::new(&[0x22; 32]).unwrap(),
        sdl: "schema { query: Query }".to_owned(),
        created_at: SystemTime::UNIX_EPOCH,
    });
    let removal = FederationStatement::RemoveSubgraph(ServiceName::new("stub").unwrap());

    assert_eq!(registration.state_key(), StateKey::SupergraphManifest);
    assert_eq!(removal.state_key(), StateKey::SupergraphManifest);
    assert_eq!(activation.state_key(), StateKey::SupergraphManifest);
}
