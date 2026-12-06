//! The state the builder works on and the snapshot reads: the shards of the raw state and the
//! structures derived from them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use iam_domain::{
    AssignmentState, CatalogueEntryState, CompiledRoleSet, DocumentHash, GlobalRevocationState,
    HttpMethod, LogEpoch, OpenApiDocument, PolicyDigestValue, PolicyState, PolicyVersion,
    PublishedSupergraph, RatePolicyId, RatePolicyState, RoleId, RouteHost, RouteId, RouteMatcher,
    RouteState, ServiceName, SessionId, StateKey, SubgraphBinding, SubgraphBindings, SubjectRef,
    SupergraphChunk, SupergraphManifest, UpstreamId, UpstreamName, UpstreamState,
    UserRevocationState,
};
use shared_domain::Uuid;

use super::shards::{Derived, Entry, Shards};

/// What one compiled grant is counted as: its key or pattern and the node of its set.
const GRANT_BYTES: usize = 96;

mod apply;

pub(super) use apply::Applier;

/// The routes of one host: their identifiers and the matcher compiled from them.
#[derive(Debug, Clone)]
pub(super) struct HostRoutes {
    pub(super) ids: BTreeSet<RouteId>,
    pub(super) matcher: Arc<dyn RouteMatcher>,
}

/// The raw state and everything derived from it, at one policy version.
#[derive(Debug, Clone)]
pub(super) struct Working {
    pub(super) shards: Shards,
    pub(super) version: PolicyVersion,
    /// The version that last changed the route table (ADR 0033).
    pub(super) route_table_version: PolicyVersion,
    pub(super) digest: PolicyDigestValue,
    pub(super) derived_hash: PolicyDigestValue,
    pub(super) log_epoch: LogEpoch,
    pub(super) hosts: Arc<BTreeMap<RouteHost, HostRoutes>>,
    pub(super) upstream_ids: Arc<BTreeMap<UpstreamId, UpstreamName>>,
    pub(super) role_subjects: Arc<BTreeMap<RoleId, Arc<BTreeSet<SubjectRef>>>>,
    pub(super) catalogues: Arc<BTreeMap<ServiceName, Arc<[CatalogueEntryState]>>>,
    pub(super) openapi_documents: Arc<BTreeMap<ServiceName, Arc<OpenApiDocument>>>,
    /// The trusted documents by hash; each text is shared with the raw record it comes from.
    pub(super) trusted_documents: Arc<BTreeMap<DocumentHash, Arc<str>>>,
    /// The active supergraph, verified against its hash; a supergraph of one chunk shares the text
    /// of its raw record.
    pub(super) supergraph: Option<PublishedSupergraph>,
    /// The bindings of the graphs of the active supergraph, from its manifest (Story 8.4); none
    /// without an active supergraph.
    pub(super) supergraph_bindings: Arc<SubgraphBindings>,
}

impl Working {
    /// The state before the first version: nothing is known.
    pub(super) fn empty(log_epoch: LogEpoch) -> Self {
        Self {
            shards: Shards::new(),
            version: PolicyVersion::ZERO,
            route_table_version: PolicyVersion::ZERO,
            digest: PolicyDigestValue::ZERO,
            derived_hash: PolicyDigestValue::ZERO,
            log_epoch,
            hosts: Arc::default(),
            upstream_ids: Arc::default(),
            role_subjects: Arc::default(),
            catalogues: Arc::default(),
            openapi_documents: Arc::default(),
            trusted_documents: Arc::default(),
            supergraph: None,
            supergraph_bindings: Arc::default(),
        }
    }

    pub(super) fn route(
        &self,
        host: &RouteHost,
        method: HttpMethod,
        path: &str,
    ) -> Option<&RouteState> {
        let id = self.hosts.get(host)?.matcher.find(method, path)?;
        let PolicyState::Route(route) = &self.shards.get(&StateKey::Route(id))?.state else {
            return None;
        };
        Some(route)
    }

    pub(super) fn upstream(&self, name: &UpstreamName) -> Option<&UpstreamState> {
        let PolicyState::Upstream(upstream) =
            &self.shards.get(&StateKey::Upstream(name.clone()))?.state
        else {
            return None;
        };
        Some(upstream)
    }

    pub(super) fn upstream_by_id(&self, id: UpstreamId) -> Option<&UpstreamState> {
        self.upstream(self.upstream_ids.get(&id)?)
    }

    pub(super) fn upstreams(&self) -> Vec<&UpstreamState> {
        self.upstream_ids
            .values()
            .filter_map(|name| self.upstream(name))
            .collect()
    }

    pub(super) fn role_set(&self, role: RoleId) -> Option<&CompiledRoleSet> {
        let Derived::Role(compiled) = &self.shards.get(&StateKey::Role(role))?.derived else {
            return None;
        };
        Some(compiled)
    }

    pub(super) fn assignments(&self, subject: &SubjectRef) -> &[AssignmentState] {
        let Some(entry) = self.shards.get(&StateKey::Subject(subject.clone())) else {
            return &[];
        };
        let Derived::Subject(list) = &entry.derived else {
            return &[];
        };
        list
    }

    pub(super) fn subjects_of_role(&self, role: RoleId) -> Vec<SubjectRef> {
        self.role_subjects
            .get(&role)
            .map(|subjects| subjects.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn rate_policy(&self, id: RatePolicyId) -> Option<&RatePolicyState> {
        let PolicyState::RatePolicy(policy) = &self.shards.get(&StateKey::RatePolicy(id))?.state
        else {
            return None;
        };
        Some(policy)
    }

    pub(super) fn session_revoked(&self, session: &SessionId) -> bool {
        self.shards
            .get(&StateKey::SessionRevocation(session.clone()))
            .is_some_and(|entry| matches!(entry.state, PolicyState::SessionRevocation(_)))
    }

    pub(super) fn user_cutoff(&self, user: Uuid) -> Option<&UserRevocationState> {
        let PolicyState::UserRevocation(state) =
            &self.shards.get(&StateKey::UserRevocation(user))?.state
        else {
            return None;
        };
        Some(state)
    }

    pub(super) fn global_cutoff(&self) -> Option<&GlobalRevocationState> {
        let PolicyState::GlobalRevocation(state) =
            &self.shards.get(&StateKey::GlobalRevocation)?.state
        else {
            return None;
        };
        Some(state)
    }

    /// An estimate of the bytes that the raw state and the derived structures hold. A list shared
    /// by several subjects is counted once.
    pub(super) fn accounted_bytes(&self) -> usize {
        let mut lists = BTreeSet::new();
        let entries = self.shards.iter().fold(0_usize, |total, (key, entry)| {
            let own = size_of::<StateKey>()
                .saturating_add(size_of::<Entry>())
                .saturating_add(key.to_string().len());
            let derived = match &entry.derived {
                Derived::Role(compiled) => size_of::<CompiledRoleSet>().saturating_add(
                    compiled
                        .key_count()
                        .saturating_add(compiled.wildcard_count())
                        .saturating_mul(GRANT_BYTES),
                ),
                Derived::Subject(list) if lists.insert(Arc::as_ptr(list).addr()) => {
                    list.len().saturating_mul(size_of::<AssignmentState>())
                }
                Derived::Nothing | Derived::Subject(_) => 0,
            };
            total.saturating_add(own).saturating_add(derived)
        });
        let index = self
            .role_subjects
            .values()
            .map(|subjects| subjects.len().saturating_mul(size_of::<SubjectRef>()))
            .fold(0_usize, usize::saturating_add);
        let documents = self
            .trusted_documents
            .values()
            .map(|document| document.len())
            .fold(0_usize, usize::saturating_add);
        let supergraph = self
            .supergraph
            .as_ref()
            .map_or(0, |supergraph| supergraph.text.len());
        entries
            .saturating_add(index)
            .saturating_add(documents)
            .saturating_add(supergraph)
    }

    pub(super) fn catalogue(&self, service: &ServiceName) -> Option<&[CatalogueEntryState]> {
        self.catalogues.get(service).map(AsRef::as_ref)
    }

    pub(super) fn openapi_document(&self, service: &ServiceName) -> Option<&OpenApiDocument> {
        self.openapi_documents.get(service).map(AsRef::as_ref)
    }

    /// The `OpenAPI` document of `service` assembled from the raw records alone, when its manifest
    /// and every chunk of it are present.
    pub(super) fn assembled_openapi_document(
        &self,
        service: &ServiceName,
    ) -> Option<OpenApiDocument> {
        let PolicyState::OpenApiManifest(manifest) = &self
            .shards
            .get(&StateKey::OpenApiManifest(service.clone()))?
            .state
        else {
            return None;
        };
        let mut text = String::new();
        for chunk in &manifest.chunks {
            let key = StateKey::OpenApiChunk {
                service: service.clone(),
                document: manifest.document.clone(),
                chunk: chunk.clone(),
            };
            let PolicyState::OpenApiChunk(stored) = &self.shards.get(&key)?.state else {
                return None;
            };
            text.push_str(&stored.text);
        }
        Some(OpenApiDocument {
            hash: manifest.document.clone(),
            text,
        })
    }

    pub(super) fn trusted_document(&self, hash: &DocumentHash) -> Option<&str> {
        self.trusted_documents.get(hash).map(AsRef::as_ref)
    }

    pub(super) fn trusted_documents(&self) -> Vec<(&DocumentHash, &str)> {
        self.trusted_documents
            .iter()
            .map(|(hash, document)| (hash, document.as_ref()))
            .collect()
    }

    pub(super) const fn supergraph(&self) -> Option<&PublishedSupergraph> {
        self.supergraph.as_ref()
    }

    /// The binding of the graph whose `join__Graph` value is `graph`, while a supergraph is active.
    pub(super) fn subgraph_binding(&self, graph: &str) -> Option<&SubgraphBinding> {
        self.supergraph.as_ref()?;
        self.supergraph_bindings.get(graph)
    }

    /// The manifest of the supergraph and its chunks in order, from the raw records alone, when the
    /// manifest and every chunk of it are present.
    pub(super) fn raw_supergraph(&self) -> Option<SupergraphRecords<'_>> {
        supergraph_records(&|key| self.shards.get(key).map(|entry| &entry.state))
    }

    pub(super) fn openapi_documents(&self) -> Vec<(&ServiceName, &OpenApiDocument)> {
        self.openapi_documents
            .iter()
            .map(|(service, document)| (service, document.as_ref()))
            .collect()
    }
}

/// The manifest of a supergraph and its chunks, in the order of the manifest.
pub(super) type SupergraphRecords<'a> = (&'a SupergraphManifest, Vec<&'a SupergraphChunk>);

/// The manifest of the supergraph and its chunks in order, as `state_of` gives the state of a key,
/// when the manifest and every chunk of it are present.
pub(super) fn supergraph_records<'a>(
    state_of: &dyn Fn(&StateKey) -> Option<&'a PolicyState>,
) -> Option<SupergraphRecords<'a>> {
    let Some(PolicyState::SupergraphManifest(manifest)) = state_of(&StateKey::SupergraphManifest)
    else {
        return None;
    };
    let chunks = manifest
        .chunks
        .iter()
        .map(|chunk| {
            let key = StateKey::SupergraphChunk {
                supergraph: manifest.supergraph.clone(),
                chunk: chunk.clone(),
            };
            if let PolicyState::SupergraphChunk(stored) = state_of(&key)? {
                Some(stored)
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some((manifest, chunks))
}

#[cfg(test)]
mod tests;
