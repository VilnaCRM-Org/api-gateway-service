//! The composition of the supergraph when the active GraphQL versions of a registered subgraph
//! change (ADR 0034, FR-8).
//!
//! An activation or a retirement of a version of a service that is registered as a subgraph
//! composes the full supergraph again, in the change that activates or retires the version: every
//! registered service takes part with its latest active SDL, and the service of the change with
//! the candidate substituted. A composition that breaks a rule refuses the change, so the active
//! supergraph, the catalogue and the policy version stay as they are; a composition that succeeds
//! adds the new active supergraph to the change.
//!
//! A registration that is added, changed or removed composes the full supergraph again in the same
//! way, with the registration substituted, when its service has an active version.
//!
//! The compositions read the registrations and the active versions outside the transaction, so
//! every caller reads the policy version first and guards its change with it: an activation, a
//! retirement, a registration and a removal each take the next policy version, so whichever of two
//! concurrent changes commits second is refused as a conflict instead of committing a supergraph
//! that misses the other (FR-8).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ChangeStatement, CompositionErrors, ContentHasher, FederationStatement, GraphQlSpec,
    GraphQlSpecRepository, InvalidSubgraph, ServiceName, SpecId, SubgraphName,
    SubgraphRegistration, SubgraphRegistrationRepository, SubgraphSchema, SubgraphSchemaParser,
    Supergraph, SupergraphActivation, SupergraphComposer, SupergraphPrintError,
};
use shared_application::http::CompositionFailure;

use crate::error::IamError;

/// The coordinate of a failure that concerns the whole schema of a subgraph.
const SCHEMA_COORDINATE: &str = "schema";

/// The change of the active versions of a service that a composition takes into account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupergraphCandidate {
    /// The version becomes the active SDL of its service.
    Activated(SpecId),
    /// The version leaves the active versions of its service; the latest other active version,
    /// if any, takes its place.
    Retired(SpecId),
}

/// The change of the subgraph registrations that a composition takes into account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistrationChange {
    /// The registration is stored in place of the stored registration of its service, if any.
    Saved(SubgraphRegistration),
    /// The registration of the service is removed.
    Removed(ServiceName),
}

impl RegistrationChange {
    /// The service whose registration changes.
    #[must_use]
    pub const fn service(&self) -> &ServiceName {
        match self {
            Self::Saved(registration) => &registration.parts().service,
            Self::Removed(service) => service,
        }
    }

    /// The registrations after the change, ordered by service.
    fn applied_to(&self, stored: Vec<SubgraphRegistration>) -> Vec<SubgraphRegistration> {
        let mut registrations: Vec<SubgraphRegistration> = stored
            .into_iter()
            .filter(|registration| &registration.parts().service != self.service())
            .collect();
        if let Self::Saved(registration) = self {
            registrations.push(registration.clone());
        }
        registrations.sort_by(|left, right| left.parts().service.cmp(&right.parts().service));
        registrations
    }
}

/// The service whose version candidate replaces its latest active SDL in a composition.
type Substitution<'a> = (&'a ServiceName, SupergraphCandidate);

/// The ports a composition reads.
#[derive(Debug, Clone)]
pub struct CompositionPorts {
    /// The subgraph registrations.
    pub registrations: Arc<dyn SubgraphRegistrationRepository>,
    /// The stored GraphQL versions and their SDL.
    pub specs: Arc<dyn GraphQlSpecRepository>,
    /// The Federation v2 subgraph parser.
    pub parser: Arc<dyn SubgraphSchemaParser>,
    /// The sha256 of the printed supergraph.
    pub hasher: Arc<dyn ContentHasher>,
}

/// Composes the supergraph of the registered subgraphs with a candidate substituted.
#[derive(Debug, Clone)]
pub struct ComposeSupergraph {
    ports: CompositionPorts,
}

/// The parsed subgraphs of a composition and the routing URL of each.
struct Subgraphs {
    schemas: Vec<SubgraphSchema>,
    routing_urls: BTreeMap<SubgraphName, String>,
}

impl ComposeSupergraph {
    /// A composition over its ports.
    #[must_use]
    pub const fn new(ports: CompositionPorts) -> Self {
        Self { ports }
    }

    /// The statement that makes the composed supergraph the active one at `at`, when `service` is
    /// registered as a subgraph.
    ///
    /// `None` when `service` is not registered, so no composition runs, and when no registered
    /// service has an active SDL once the candidate is substituted, so there is nothing to compose.
    ///
    /// # Errors
    ///
    /// [`IamError::CompositionFailed`], sorted by coordinate then code: the parse failures of
    /// every subgraph that is not Federation v2 or uses an unsupported directive, reported alone
    /// because the composition rules run only when every subgraph parses; else every broken
    /// composition rule, or a printed supergraph above 8 MiB; [`IamError::Invalid`] for a stored SDL that does not parse; [`IamError::Storage`]
    /// when a repository fails.
    pub async fn statement(
        &self,
        service: &ServiceName,
        candidate: SupergraphCandidate,
        at: SystemTime,
    ) -> Result<Option<ChangeStatement>, IamError> {
        let registrations = self.ports.registrations.find_all().await?;
        if !registrations
            .iter()
            .any(|registration| &registration.parts().service == service)
        {
            return Ok(None);
        }
        self.composed(&registrations, Some((service, candidate)), at)
            .await
    }

    /// The statement that makes the supergraph composed with the registration change substituted
    /// the active one at `at`, when the service of the change has an active version.
    ///
    /// Every registered service takes part with its latest active SDL: with the saved registration
    /// in place of the stored one of its service, or without the removed one. `None` when the
    /// service of the change has no active version, so the supergraph cannot change, and when no
    /// registered service has an active SDL after the change, which keeps the stored supergraph.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::statement`].
    pub async fn registration_statement(
        &self,
        change: &RegistrationChange,
        at: SystemTime,
    ) -> Result<Option<ChangeStatement>, IamError> {
        if self
            .ports
            .specs
            .find_active(change.service())
            .await?
            .is_empty()
        {
            return Ok(None);
        }
        let registrations = change.applied_to(self.ports.registrations.find_all().await?);
        self.composed(&registrations, None, at).await
    }

    /// The statement that activates the supergraph of `registrations` with the version candidate
    /// of a service substituted, if any; `None` when no registration has an SDL.
    async fn composed(
        &self,
        registrations: &[SubgraphRegistration],
        substitution: Option<Substitution<'_>>,
        at: SystemTime,
    ) -> Result<Option<ChangeStatement>, IamError> {
        let subgraphs = self.subgraphs(registrations, substitution).await?;
        if subgraphs.schemas.is_empty() {
            return Ok(None);
        }
        let composed = SupergraphComposer::compose(&subgraphs.schemas)
            .map_err(|errors| composition_failed(&errors))?;
        let supergraph =
            Supergraph::print(&composed, &subgraphs.routing_urls).map_err(print_failed)?;
        Ok(Some(self.activation(supergraph.sdl().to_owned(), at)))
    }

    /// The parsed subgraphs of every registered service that has an SDL with the candidate
    /// substituted.
    async fn subgraphs(
        &self,
        registrations: &[SubgraphRegistration],
        substitution: Option<Substitution<'_>>,
    ) -> Result<Subgraphs, IamError> {
        let mut subgraphs = Subgraphs {
            schemas: Vec::new(),
            routing_urls: BTreeMap::new(),
        };
        let mut failures = Vec::new();
        for registration in registrations {
            let parts = registration.parts();
            let Some(sdl) = self.sdl_of(&parts.service, substitution).await? else {
                continue;
            };
            let name = registration.subgraph();
            subgraphs
                .routing_urls
                .insert(name.clone(), parts.routing_url.to_string());
            match self.ports.parser.parse(name, &sdl) {
                Ok(schema) => subgraphs.schemas.push(schema),
                Err(invalid) => failures.push(subgraph_failure(invalid)?),
            }
        }
        if failures.is_empty() {
            Ok(subgraphs)
        } else {
            failures.sort_by(|left, right| {
                (&left.coordinate, &left.code).cmp(&(&right.coordinate, &right.code))
            });
            Err(IamError::CompositionFailed(failures))
        }
    }

    /// The SDL that `registered` takes part with: the candidate for the service of the change,
    /// otherwise its latest active version.
    ///
    /// A retired version is left out for every service: its identifier names a version of the
    /// service of the change only, so leaving it out of another service changes nothing.
    async fn sdl_of(
        &self,
        registered: &ServiceName,
        substitution: Option<Substitution<'_>>,
    ) -> Result<Option<String>, IamError> {
        match substitution {
            Some((service, SupergraphCandidate::Activated(id))) if registered == service => {
                Ok(self.ports.specs.find_sdl(id).await?)
            }
            Some((_service, SupergraphCandidate::Retired(id))) => {
                self.latest_active_sdl(registered, Some(id)).await
            }
            Some(_) | None => self.latest_active_sdl(registered, None).await,
        }
    }

    /// The SDL of the latest active version of `service` other than `excluded`: the one activated
    /// last, then created last, then with the greatest identifier.
    async fn latest_active_sdl(
        &self,
        service: &ServiceName,
        excluded: Option<SpecId>,
    ) -> Result<Option<String>, IamError> {
        let latest = self
            .ports
            .specs
            .find_active(service)
            .await?
            .into_iter()
            .filter(|spec| Some(spec.parts().id) != excluded)
            .max_by_key(recency);
        match latest {
            Some(spec) => Ok(self.ports.specs.find_sdl(spec.parts().id).await?),
            None => Ok(None),
        }
    }

    /// The statement that activates the supergraph `sdl`, composed at `at`.
    fn activation(&self, sdl: String, at: SystemTime) -> ChangeStatement {
        let content_hash = self.ports.hasher.hash(sdl.as_bytes());
        ChangeStatement::SaveFederation(Box::new(FederationStatement::ActivateSupergraph(
            SupergraphActivation {
                content_hash,
                sdl,
                created_at: at,
            },
        )))
    }
}

/// The order of recency of an active version: its activation, its creation, its identifier.
const fn recency(spec: &GraphQlSpec) -> (Option<SystemTime>, SystemTime, SpecId) {
    let parts = spec.parts();
    (parts.activated_at, parts.created_at, parts.id)
}

/// The failure that a subgraph which cannot take part in a composition is.
///
/// # Errors
///
/// [`IamError::Invalid`] for a stored SDL that does not parse at all, which is no composition rule.
fn subgraph_failure(invalid: InvalidSubgraph) -> Result<CompositionFailure, IamError> {
    let message = invalid.to_string();
    let code = invalid.code().unwrap_or_default().to_owned();
    let (subgraph, coordinate) = match invalid {
        InvalidSubgraph::Spec(spec) => return Err(IamError::from(spec)),
        InvalidSubgraph::NotFederationV2 { subgraph } => (subgraph, SCHEMA_COORDINATE.to_owned()),
        InvalidSubgraph::UnsupportedDirective {
            subgraph,
            coordinate,
            ..
        } => (subgraph, coordinate),
    };
    Ok(CompositionFailure {
        code,
        coordinate,
        subgraphs: vec![subgraph.to_string()],
        message,
    })
}

/// The refusal that the broken rules of a composition are, in their deterministic order.
fn composition_failed(errors: &CompositionErrors) -> IamError {
    IamError::CompositionFailed(
        errors
            .errors()
            .iter()
            .map(|error| CompositionFailure {
                code: error.code().as_str().to_owned(),
                coordinate: error.coordinate().to_owned(),
                subgraphs: error.subgraphs().iter().map(ToString::to_string).collect(),
                message: error.message(),
            })
            .collect(),
    )
}

/// The refusal of a supergraph that cannot be printed: `SUPERGRAPH_TOO_LARGE` is a composition
/// rule, and a subgraph without a routing URL is a defect, since every composed subgraph is a
/// registration with its URL.
fn print_failed(error: SupergraphPrintError) -> IamError {
    match error {
        SupergraphPrintError::TooLarge(errors) => composition_failed(&errors),
        missing @ SupergraphPrintError::MissingRoutingUrl(_) => {
            IamError::Internal(Box::new(missing))
        }
    }
}

#[cfg(test)]
mod tests;
