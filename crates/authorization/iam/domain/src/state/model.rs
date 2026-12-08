//! The full state of each entity, as one record of the policy state topic carries it.
//!
//! The states are plain data: the order of every list is canonical, so that the same entity always
//! has the same state, and so the same encoded bytes and the same entity hash.

use std::sync::Arc;

use shared_domain::Uuid;

use crate::error::InvalidStateRecord;
use crate::micros;
use crate::port::content_hasher::ContentHasher;
use crate::rate_policy::RatePolicyParts;
use crate::rate_policy::fields::RatePolicyFields;
use crate::revocation::global_token_cutoff::GlobalTokenCutoff;
use crate::revocation::session_revocation::SessionRevocation;
use crate::revocation::user_token_cutoff::UserTokenCutoff;
use crate::route::RouteParts;
use crate::route::fields::RouteFields;
use crate::state::key::{ChunkId, StateKey};
use crate::state::supergraph::{SupergraphChunk, SupergraphManifest};
use crate::trusted_document::{ClientName, DocumentHash, TrustedDocumentParts};
use crate::upstream::UpstreamParts;
use crate::upstream::settings::UpstreamSettings;
use crate::value_object::assignment_scope::AssignmentScope;
use crate::value_object::entity_version::EntityVersion;
use crate::value_object::identifier::{RatePolicyId, RoleId, RouteId, UpstreamId};
use crate::value_object::policy_digest_value::PolicyDigestValue;
use crate::value_object::policy_version::PolicyVersion;
use crate::value_object::role_kind::RoleKind;
use crate::value_object::service_name::ServiceName;
use crate::value_object::session_id::SessionId;
use crate::value_object::subject::SubjectRef;
use crate::value_object::upstream_name::UpstreamName;

/// One grant of a role: the text of its key or pattern, and whether it still takes part in
/// decisions (an orphaned grant does not).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GrantState {
    /// The permission key or wildcard pattern.
    pub key: String,
    /// Whether the grant is active.
    pub active: bool,
}

/// The state of a role that is not deleted: a deleted role is a tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleState {
    /// The identifier.
    pub id: RoleId,
    /// The name.
    pub name: String,
    /// The description, when the role has one.
    pub description: Option<String>,
    /// Whether IAM or an administrator manages the role.
    pub kind: RoleKind,
    /// The optimistic-concurrency version of the role.
    pub version: EntityVersion,
    /// The grants.
    pub grants: Vec<GrantState>,
}

impl RoleState {
    /// The same state with its grants in canonical order.
    #[must_use]
    pub fn canonical(mut self) -> Self {
        self.grants.sort();
        self
    }
}

/// One assignment of a subject that is not revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssignmentState {
    /// The assigned role.
    pub role: RoleId,
    /// The scope of the assignment.
    pub scope: AssignmentScope,
    /// When the assignment expires, in whole microseconds since 1970.
    pub expires_at_micros: Option<i64>,
}

/// The full assignment list of one subject; a subject without assignment is a tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectState {
    /// The subject.
    pub subject: SubjectRef,
    /// The assignments.
    pub assignments: Vec<AssignmentState>,
}

impl SubjectState {
    /// The same state with its assignments in canonical order.
    #[must_use]
    pub fn canonical(mut self) -> Self {
        self.assignments.sort();
        self
    }
}

/// One active entry of a service catalogue.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CatalogueEntryState {
    /// The permission key.
    pub key: String,
    /// Whether a wildcard never covers the key.
    pub sensitive: bool,
    /// Whether every check of the key is audited.
    pub audit_always: bool,
    /// The named type a GraphQL field returns; `None` for a REST key and for a catalogue written
    /// before the type graph travelled with it (Story 10.8).
    pub return_type: Option<String>,
    /// The possible types of `return_type` when it is an interface or a union; empty otherwise.
    pub possible_types: Vec<String>,
}

impl CatalogueEntryState {
    /// An entry without type information, as every REST key and every key of an older catalogue is.
    #[must_use]
    pub const fn untyped(key: String, [sensitive, audit_always]: [bool; 2]) -> Self {
        Self {
            key,
            sensitive,
            audit_always,
            return_type: None,
            possible_types: Vec::new(),
        }
    }
}

/// One content-addressed chunk of the entries of a service catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueChunk {
    /// The service.
    pub service: ServiceName,
    /// The entries, in key order.
    pub entries: Vec<CatalogueEntryState>,
}

/// The chunks that make the catalogue of a service; a snapshot applies the catalogue only when the
/// manifest and every chunk of it are present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueManifest {
    /// The service.
    pub service: ServiceName,
    /// The catalogue epoch the manifest was written at.
    pub catalog_epoch: i64,
    /// The chunks, in the order of their entries.
    pub chunks: Vec<ChunkId>,
}

/// The manifest of the `OpenAPI` document a service publishes: the document of its most recently
/// activated active version (ADR 0033). A service without an active version has no manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiDocumentManifest {
    /// The service.
    pub service: ServiceName,
    /// The content hash of the whole document.
    pub document: ChunkId,
    /// The chunks that hold the text of the document, in order.
    pub chunks: Vec<ChunkId>,
}

/// One content-addressed chunk of the text of an `OpenAPI` document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiDocumentChunk {
    /// The service.
    pub service: ServiceName,
    /// The content hash of the whole document the chunk belongs to.
    pub document: ChunkId,
    /// The text of the chunk: a piece of the document that ends on a character boundary.
    pub text: String,
}

/// The `OpenAPI` document of a service as a snapshot holds it, once its manifest and every chunk
/// are present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiDocument {
    /// The content hash of the document.
    pub hash: ChunkId,
    /// The text of the document.
    pub text: String,
}

/// The state of an upstream that is not deleted: a deleted upstream is a tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamState {
    /// The identifier.
    pub id: UpstreamId,
    /// The name, which the key of the record carries as well.
    pub name: UpstreamName,
    /// The settings.
    pub settings: UpstreamSettings,
    /// Whether IAM manages the upstream.
    pub system: bool,
    /// The optimistic-concurrency version of the upstream.
    pub version: EntityVersion,
}

impl UpstreamState {
    /// The state of a stored upstream.
    #[must_use]
    pub fn of(parts: &UpstreamParts) -> Self {
        Self {
            id: parts.id,
            name: parts.name.clone(),
            settings: parts.settings.clone(),
            system: parts.system,
            version: parts.version,
        }
    }
}

/// The state of a route that is not deleted: a deleted route is a tombstone. The rate policies
/// stay in the order they apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteState {
    /// The identifier.
    pub id: RouteId,
    /// The configuration.
    pub fields: RouteFields,
    /// Whether IAM manages the route.
    pub system: bool,
    /// The optimistic-concurrency version of the route.
    pub version: EntityVersion,
}

impl RouteState {
    /// The state of a stored route.
    #[must_use]
    pub fn of(parts: &RouteParts) -> Self {
        Self {
            id: parts.id,
            fields: parts.fields.clone(),
            system: parts.system,
            version: parts.version,
        }
    }
}

/// The state of a rate policy that is not deleted: a deleted rate policy is a tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatePolicyState {
    /// The identifier.
    pub id: RatePolicyId,
    /// The configuration.
    pub fields: RatePolicyFields,
    /// The optimistic-concurrency version of the rate policy.
    pub version: EntityVersion,
}

impl RatePolicyState {
    /// The state of a stored rate policy.
    #[must_use]
    pub fn of(parts: &RatePolicyParts) -> Self {
        Self {
            id: parts.id,
            fields: parts.fields.clone(),
            version: parts.version,
        }
    }
}

/// The state of a revoked session: every token of the session is refused until the record is
/// pruned. The key of the record carries the session as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRevocationState {
    /// The revoked session.
    pub session: SessionId,
    /// The user the session belongs to.
    pub user: Uuid,
    /// When the revocation was recorded, in whole microseconds since 1970.
    pub revoked_at_micros: i64,
    /// The earliest instant at which the record may be pruned, in whole microseconds since 1970.
    pub prune_after_micros: i64,
}

impl SessionRevocationState {
    /// The state of a stored session revocation.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidStateRecord::Field`] when a time cannot be kept in microseconds.
    pub fn of(revocation: &SessionRevocation) -> Result<Self, InvalidStateRecord> {
        Ok(Self {
            session: revocation.session.clone(),
            user: revocation.user,
            revoked_at_micros: micros::since_epoch(revocation.revoked_at)
                .ok_or(InvalidStateRecord::Field { field: "revokedAt" })?,
            prune_after_micros: micros::since_epoch(revocation.prune_after).ok_or(
                InvalidStateRecord::Field {
                    field: "pruneAfter",
                },
            )?,
        })
    }
}

/// The state of a user cut-off: every token of the user issued at or before the instant is
/// refused. The key of the record carries the user as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRevocationState {
    /// The user.
    pub user: Uuid,
    /// Tokens whose `iat` is at or before this instant are refused, in whole microseconds since
    /// 1970.
    pub tokens_valid_after_micros: i64,
    /// The earliest instant at which the record may be pruned, in whole microseconds since 1970.
    pub prune_after_micros: i64,
}

impl UserRevocationState {
    /// The state of a stored user cut-off.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidStateRecord::Field`] when a time cannot be kept in microseconds.
    pub fn of(cutoff: &UserTokenCutoff) -> Result<Self, InvalidStateRecord> {
        Ok(Self {
            user: cutoff.user,
            tokens_valid_after_micros: micros::since_epoch(cutoff.tokens_valid_after).ok_or(
                InvalidStateRecord::Field {
                    field: "tokensValidAfter",
                },
            )?,
            prune_after_micros: micros::since_epoch(cutoff.prune_after).ok_or(
                InvalidStateRecord::Field {
                    field: "pruneAfter",
                },
            )?,
        })
    }
}

/// The state of the global cut-off: every token issued at or before the instant is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalRevocationState {
    /// Tokens whose `iat` is at or before this instant are refused, in whole microseconds since
    /// 1970.
    pub tokens_valid_after_micros: i64,
}

impl GlobalRevocationState {
    /// The state of the stored global cut-off.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidStateRecord::Field`] when the time cannot be kept in microseconds.
    pub fn of(cutoff: &GlobalTokenCutoff) -> Result<Self, InvalidStateRecord> {
        Ok(Self {
            tokens_valid_after_micros: micros::since_epoch(cutoff.tokens_valid_after).ok_or(
                InvalidStateRecord::Field {
                    field: "tokensValidAfter",
                },
            )?,
        })
    }
}

/// The state of a registered trusted document (ADR 0034): a removed document is a tombstone. The
/// key of the record carries the hash as well.
///
/// The document is shared: the snapshot of a gateway resolves a hash to the same text the record
/// holds, so each document is kept in memory once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDocumentState {
    /// The sha256 of the document, in lower-case hexadecimal.
    pub hash: DocumentHash,
    /// The client that sends the document.
    pub client_name: ClientName,
    /// The GraphQL document.
    pub document: Arc<str>,
}

impl TrustedDocumentState {
    /// The state of a stored trusted document.
    #[must_use]
    pub fn of(parts: &TrustedDocumentParts) -> Self {
        Self {
            hash: parts.hash.clone(),
            client_name: parts.client_name.clone(),
            document: Arc::from(parts.document.as_str()),
        }
    }

    /// Checks that the document hashes to its hash.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidStateRecord::TrustedDocumentDigest`] when `hasher` gives another sha256.
    pub fn verify(&self, hasher: &dyn ContentHasher) -> Result<(), InvalidStateRecord> {
        if DocumentHash::from(hasher.hash(self.document.as_bytes())) == self.hash {
            Ok(())
        } else {
            Err(InvalidStateRecord::TrustedDocumentDigest)
        }
    }
}

/// The version and the digest that a versioned transaction ended with: the last record of the
/// version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyHead {
    /// The policy version.
    pub version: PolicyVersion,
    /// The digest of the whole policy state at that version.
    pub digest: PolicyDigestValue,
}

/// The state that one record carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyState {
    /// A role.
    Role(RoleState),
    /// The assignments of a subject.
    Subject(SubjectState),
    /// The manifest of a service catalogue.
    Manifest(CatalogueManifest),
    /// A chunk of a service catalogue.
    Chunk(CatalogueChunk),
    /// The manifest of the `OpenAPI` document of a service.
    OpenApiManifest(OpenApiDocumentManifest),
    /// A chunk of the `OpenAPI` document of a service.
    OpenApiChunk(OpenApiDocumentChunk),
    /// An upstream.
    Upstream(UpstreamState),
    /// A route.
    Route(RouteState),
    /// A rate policy.
    RatePolicy(RatePolicyState),
    /// A revoked session.
    SessionRevocation(SessionRevocationState),
    /// The cut-off of a user.
    UserRevocation(UserRevocationState),
    /// The global cut-off.
    GlobalRevocation(GlobalRevocationState),
    /// A trusted document.
    TrustedDocument(TrustedDocumentState),
    /// The manifest of the active supergraph.
    SupergraphManifest(SupergraphManifest),
    /// A chunk of the active supergraph.
    SupergraphChunk(SupergraphChunk),
    /// The head of a version.
    Head(PolicyHead),
}

impl PolicyState {
    /// Whether this state is the one that `key` names.
    #[must_use]
    pub fn belongs_to(&self, key: &StateKey) -> bool {
        match (self, key) {
            (Self::Role(role), StateKey::Role(id)) => role.id == *id,
            (Self::Subject(state), StateKey::Subject(subject)) => state.subject == *subject,
            (Self::Manifest(manifest), StateKey::CatalogueManifest(service)) => {
                manifest.service == *service
            }
            (Self::Chunk(chunk), StateKey::CatalogueChunk { service, .. }) => {
                chunk.service == *service
            }
            (Self::OpenApiManifest(manifest), StateKey::OpenApiManifest(service)) => {
                manifest.service == *service
            }
            (
                Self::OpenApiChunk(chunk),
                StateKey::OpenApiChunk {
                    service, document, ..
                },
            ) => chunk.service == *service && chunk.document == *document,
            (Self::Upstream(upstream), StateKey::Upstream(name)) => upstream.name == *name,
            (Self::Route(route), StateKey::Route(id)) => route.id == *id,
            (Self::RatePolicy(policy), StateKey::RatePolicy(id)) => policy.id == *id,
            (Self::SessionRevocation(state), StateKey::SessionRevocation(session)) => {
                state.session == *session
            }
            (Self::UserRevocation(state), StateKey::UserRevocation(user)) => state.user == *user,
            (Self::TrustedDocument(state), StateKey::TrustedDocument(hash)) => state.hash == *hash,
            (Self::SupergraphChunk(chunk), StateKey::SupergraphChunk { supergraph, .. }) => {
                chunk.supergraph == *supergraph
            }
            (Self::GlobalRevocation(_), StateKey::GlobalRevocation)
            | (Self::SupergraphManifest(_), StateKey::SupergraphManifest)
            | (Self::Head(_), StateKey::Head) => true,
            _ => false,
        }
    }
}

/// One record of the policy state topic: a key and its full state, or a tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateRecord {
    key: StateKey,
    state: Option<PolicyState>,
}

impl StateRecord {
    /// A record whose state is the one the key names, or a tombstone when `state` is `None`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidStateRecord::Field`] when the state is not the one that the key names.
    pub fn new(key: StateKey, state: Option<PolicyState>) -> Result<Self, InvalidStateRecord> {
        if state.as_ref().is_some_and(|state| !state.belongs_to(&key)) {
            return Err(InvalidStateRecord::Field { field: "state" });
        }
        Ok(Self { key, state })
    }

    /// The key.
    #[must_use]
    pub const fn key(&self) -> &StateKey {
        &self.key
    }

    /// The full state, or `None` for a tombstone.
    #[must_use]
    pub const fn state(&self) -> Option<&PolicyState> {
        self.state.as_ref()
    }

    /// Whether the record deletes its key.
    #[must_use]
    pub const fn is_tombstone(&self) -> bool {
        self.state.is_none()
    }
}

#[cfg(test)]
mod tests;
