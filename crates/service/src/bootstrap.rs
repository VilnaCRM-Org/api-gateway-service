//! The composition root: the only place where adapters meet use cases (AD-04).
//!
//! [`Adapters`] holds every driven port; [`router`] registers the handlers and builds the
//! application from it, so a test replaces any port by assigning a field or calling
//! [`Adapters::with_probe`].

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::header::InvalidHeaderValue;
use health_check_application::HealthCheckState;
use health_check_application::HealthService;
use health_check_domain::HealthProbe;
use health_check_infrastructure::{CacheProbe, PostgresProbe};
use iam_application::MaintenanceSettings;
use iam_application::PublishingUnitOfWork;
use iam_application::VerifySecurityAuditChainQueryHandler;
use iam_application::graphql::{
    AsyncGraphQlSchemaParser, AsyncGraphQlSubgraphParser, IamAuthorizationExtension,
};
use iam_application::http::IamState;
use iam_application::http::JsonOpenApiDocumentParser;
use iam_application::{
    AccessDecisionService, ServiceCatalogLoader, ValidateAccessBatchQueryHandler,
    ValidateAccessQueryHandler,
};
use iam_application::{
    ActivationReads, CreateGraphQlPermissionsCommandHandler,
    GetGraphQlPermissionsCreatedQueryHandler,
};
use iam_application::{AdministratorSafeguard, RevokeUserRoleReads, SafeguardPorts};
use iam_application::{
    ApplyRouteConfigurationCommandHandler, GetRouteConfigurationQueryHandler,
    PreviewRouteConfigurationQueryHandler,
};
use iam_application::{
    AssignUserRoleCommandHandler, GetUserRolePermissionsQueryHandler, GetUserRoleQueryHandler,
    ListUserRolesQueryHandler, RevokeUserRoleCommandHandler, UpdateUserRoleCommandHandler,
};
use iam_application::{
    BulkDeletionPath, CreateRoleCommandHandler, DeleteRoleCommandHandler, DeleteRoleReads,
    GetRoleQueryHandler, ListRolesQueryHandler, UpdateRoleCommandHandler,
};
use iam_application::{ComposeSupergraph, CompositionPorts};
use iam_application::{
    CreateRatePolicyCommandHandler, DeleteRatePolicyCommandHandler, GetRatePolicyQueryHandler,
    ListRatePoliciesQueryHandler, UpdateRatePolicyCommandHandler,
};
use iam_application::{
    CreateRestPermissionsCommandHandler, GetRestPermissionsCreatedQueryHandler, RestActivationReads,
};
use iam_application::{
    CreateRouteCommandHandler, DeleteRouteCommandHandler, DeleteRoutePorts, GetRouteQueryHandler,
    ListRoutesQueryHandler, RoutePorts, UpdateRouteCommandHandler,
};
use iam_application::{
    CreateUpstreamCommandHandler, DeleteUpstreamCommandHandler, DeleteUpstreamPorts,
    GetUpstreamQueryHandler, ListUpstreamsQueryHandler, UpdateUpstreamCommandHandler,
};
use iam_application::{
    FindGraphQlSpecQueryHandler, GetGraphQlSpecDiffQueryHandler, GetGraphQlSpecQueryHandler,
    GetGraphQlSpecsQueryHandler, LoadGraphQlSpecCommandHandler,
};
use iam_application::{
    FindOpenApiSpecQueryHandler, GetOpenApiSpecDiffQueryHandler, GetOpenApiSpecQueryHandler,
    GetOpenApiSpecsQueryHandler, LoadOpenApiSpecCommandHandler,
};
use iam_application::{
    GetAccessDecisionQueryHandler, GetAccessDecisionsQueryHandler, SearchBounds,
};
use iam_application::{GetBulkOperationQueryHandler, ListBulkOperationsQueryHandler};
use iam_application::{
    GetChangeReceiptQueryHandler, GetIdempotentReplayQueryHandler, GetPolicyEpochQueryHandler,
};
use iam_application::{
    GetGlobalTokenCutoffQueryHandler, GetSecurityAuditEventQueryHandler,
    GetSecurityAuditEventsQueryHandler, GetSessionRevocationQueryHandler,
    GetUserTokenCutoffQueryHandler, ListSessionRevocationsQueryHandler,
};
use iam_application::{
    GetGraphQlPermissionQueryHandler, GetGraphQlPermissionsQueryHandler, PermissionReads,
};
use iam_application::{
    GetRestPermissionQueryHandler, GetRestPermissionsQueryHandler, RestPermissionReads,
};
use iam_application::{
    GetRolePermissionsQueryHandler, SetRolePermissionsCommandHandler, SetRolePermissionsReads,
};
use iam_application::{GuardReads, GuardedUnitOfWork};
use iam_application::{IamAccessGuard, RecordRejectedAttemptCommandHandler};
use iam_application::{
    PolicyTopicHead, ResyncPolicyCommandHandler, ResyncPolicyPorts, RevokeSessionsCommandHandler,
    SetGlobalTokenCutoffCommandHandler,
};
use iam_application::{RegisterOwnSpecsCommand, RegisterOwnSpecsCommandHandler};
use iam_application::{ResolveSubjectTokenQueryHandler, ResolveTokenQueryHandler};
use iam_application::{RetireGraphQlSpecCommandHandler, RetireOpenApiSpecCommandHandler};
use iam_domain::AccessLogQuery;
use iam_domain::CursorSeal;
use iam_domain::GraphQlPermissionRepository;
use iam_domain::GraphQlSpecRepository;
use iam_domain::OpenApiSpecRepository;
use iam_domain::RatePolicyRepository;
use iam_domain::RestPermissionRepository;
use iam_domain::RoleRepository;
use iam_domain::RouteRepository;
use iam_domain::RouteReview;
use iam_domain::SingletonLeadership;
use iam_domain::StartupLock;
use iam_domain::SubgraphRegistrationRepository;
use iam_domain::TokenLifetimeFloor;
use iam_domain::TrustedDocumentRepository;
use iam_domain::UpstreamRepository;
use iam_domain::UserRoleRepository;
use iam_domain::{
    AccessTokenVerifier, ChangeReceiptRepository, IdempotencyRepository, PolicyEpochRepository,
    PolicyReadRepository, RejectedAttemptLog, SecurityAuditLog,
};
use iam_domain::{BulkOperationRepository, BulkRoleTargetStore};
use iam_domain::{ExpiredRevocationStore, MaintenanceStore, TaskStateRepository};
use iam_domain::{IamUnitOfWork, OWN_SPECIFICATIONS_LOCK, RepositoryError, RequestDigester};
use iam_domain::{PolicyLogTail, PolicyStateInventory};
use iam_domain::{RevocationRepository, RevocationView, TokenMemo, TokenRepository};
use iam_infrastructure::BufferedRejectedAttemptLog;
use iam_infrastructure::HmacCursorSeal;
use iam_infrastructure::KubernetesSettings;
use iam_infrastructure::MatchitRouteTableCompiler;
use iam_infrastructure::PgGraphQlPermissionRepository;
use iam_infrastructure::PgGraphQlSpecRepository;
use iam_infrastructure::PgOpenApiSpecRepository;
use iam_infrastructure::PgRatePolicyRepository;
use iam_infrastructure::PgRestPermissionRepository;
use iam_infrastructure::PgRoleRepository;
use iam_infrastructure::PgRouteRepository;
use iam_infrastructure::PgSubgraphRegistrationRepository;
use iam_infrastructure::PgTrustedDocumentRepository;
use iam_infrastructure::PgUpstreamRepository;
use iam_infrastructure::PgUserRoleRepository;
use iam_infrastructure::Sha256ContentHasher;
use iam_infrastructure::Sha256RequestDigester;
use iam_infrastructure::{
    AdvisoryLockLeadership, PgIamUnitOfWork, PgPropagationStore, PgStartupLock,
};
use iam_infrastructure::{
    CachingTokenRepository, MokaTokenMemo, PgRevocationRepository, PgRevocationView,
    PgTokenLifetimeFloor,
};
use iam_infrastructure::{JsonStateRecordCodec, KrafkaPolicyLogTail, PgPolicyStateInventory};
use iam_infrastructure::{
    JwtAccessTokenVerifier, JwtKeyFileError, PgBulkOperationRepository, PgBulkRoleTargetStore,
    PgChangeReceiptRepository, PgIdempotencyRepository, PgPolicyEpochRepository,
    PgPolicyReadRepository, PgSecurityAuditLog,
};
use iam_infrastructure::{PgMaintenanceStore, PgTaskStateRepository};
use shared_domain::{Clock, CommandBus, CommandHandler as _, EventBus, QueryBus, UuidGenerator};
use shared_infrastructure::bus::{
    DuplicateHandler, InMemoryCommandBus, InMemoryEventBus, InMemoryQueryBus,
};
use shared_infrastructure::cache::MokaCache;
use shared_infrastructure::clock::SystemClock;
use shared_infrastructure::id::UuidV7Generator;
use shared_infrastructure::persistence::connect_lazy;
use some_module_application::http::SomeModuleState;
use some_module_application::{
    AuditExampleApiResourceCreated, CreateExampleApiResourceHandler, GetExampleApiResourceHandler,
    ListExampleApiResourcesHandler,
};
use some_module_domain::ExampleApiResourceRepository;
use some_module_infrastructure::PgExampleApiResourceRepository;

use crate::config::{AccessLogQuerySettings, BulkSettings, Config};
use crate::graphql::schema;
use crate::http::AppState;
use crate::http::router::assemble_with_iam_routes;
use crate::openapi::{self, ExportError};
use propagation::register_propagation_queries;

pub use access_log_query::{HyperLokiQueryTransport, access_log_query};
pub use access_log_store_probe::AccessLogStoreProbe;
pub use administrator::{
    AdministratorError, Bootstrapped, PrincipalSeed, bootstrap_administrator,
    bootstrap_with_routes, bootstrap_without_administrator, repair_gateway_routes, seed_principals,
    seed_upstreams,
};
pub use anti_entropy::AntiEntropyAdapters;
pub use outbox_relay::{OutboxRelayAdapters, forward_notifications};
pub use propagation::PropagationAdapters;
pub use service_accounts::ServiceAccountAdapters;
pub use tasks::{TaskMode, TaskStop, TaskSupervisor, singleton_set, start_tasks};
pub use user_events::UserEventAdapters;

/// Every driven port of the application.
#[derive(Debug)]
pub struct Adapters {
    /// Repository of the example context.
    pub repository: Arc<dyn ExampleApiResourceRepository>,
    /// Repository of the IAM policy epoch.
    pub policy_epochs: Arc<dyn PolicyEpochRepository>,
    /// Reader of the policy data of a decision in repeatable-read snapshots.
    pub policy_reads: Arc<dyn PolicyReadRepository>,
    /// Repository of the bulk operations and their progress.
    pub bulk_operations: Arc<dyn BulkOperationRepository>,
    /// The role that each role-deletion bulk operation deletes.
    pub bulk_targets: Arc<dyn BulkRoleTargetStore>,
    /// The chunk size and the rate cap of the bulk operation runner.
    pub bulk: BulkSettings,
    /// Lists the entities of the policy that a resync publishes.
    pub policy_inventory: Arc<dyn PolicyStateInventory>,
    /// The bounded reads of the state topic that a resync starts above.
    pub policy_tail: Arc<dyn PolicyLogTail>,
    /// The hash-chained IAM security audit log.
    pub security_audit_log: Arc<dyn SecurityAuditLog>,
    /// Reads the access decisions of the audit lane back from the log store (Loki).
    pub access_log_query: Arc<dyn AccessLogQuery>,
    /// The per-replica buffer of refused IAM requests that the rejected-attempt writer appends to
    /// the audit log.
    pub rejected_attempts: Arc<dyn RejectedAttemptLog>,
    /// The cross-instance lock that serializes the startup registration of IAM's specifications.
    pub startup_lock: Arc<dyn StartupLock>,
    /// `IAM_NAMESPACE`: where the seeded upstream of the management API points.
    pub iam_namespace: Option<String>,
    /// Fences each batch of a singleton task to one replica with an advisory lock.
    pub singleton_leadership: Arc<dyn SingletonLeadership>,
    /// Finds and removes what the maintenance task keeps small, and anchors the audit chain.
    pub maintenance_store: Arc<dyn MaintenanceStore>,
    /// Finds the revocation records whose prune-after instant has passed, for the tombstone
    /// emitter.
    pub expired_revocations: Arc<dyn ExpiredRevocationStore>,
    /// Reader of what the committed batches of singleton tasks recorded.
    pub task_states: Arc<dyn TaskStateRepository>,
    /// How often the maintenance task runs and how long orphaned grants are kept.
    pub maintenance: MaintenanceSettings,
    /// The outbox relay and its wake-up; `None` runs no relay, as in a test that builds the
    /// application without Kafka.
    pub outbox_relay: Option<OutboxRelayAdapters>,
    /// Reader of the receipts of committed IAM changes.
    pub change_receipts: Arc<dyn ChangeReceiptRepository>,
    /// Reader of the idempotency records of IAM writes.
    pub idempotency_records: Arc<dyn IdempotencyRepository>,
    /// Reader of the IAM roles.
    pub roles: Arc<dyn RoleRepository>,
    /// Reader of the upstreams of the gateway configuration.
    pub upstreams: Arc<dyn UpstreamRepository>,
    /// Reader of the routes of the gateway configuration.
    pub routes: Arc<dyn RouteRepository>,
    /// Reader of the rate policies of the gateway configuration.
    pub rate_policies: Arc<dyn RatePolicyRepository>,
    /// Reader of the trusted documents of the federated routes.
    pub trusted_documents: Arc<dyn TrustedDocumentRepository>,
    /// What the policy status and the propagation wait read; `None` registers neither, as in a
    /// test that builds the application without Sync-Fence.
    pub propagation: Option<PropagationAdapters>,
    /// The consumer of the User service events; `None` starts no consumer, as when
    /// `USER_EVENTS_TOPIC` is unset.
    pub user_events: Option<UserEventAdapters>,
    /// Commits an administrative IAM change atomically.
    pub unit_of_work: Arc<dyn IamUnitOfWork>,
    /// Commits the changes of the REST and GraphQL writes and waits for the Kafka acknowledgement
    /// of their policy version (`PUBLISH_WAIT_TIMEOUT`); the bootstrap and the maintenance task
    /// commit through [`Self::unit_of_work`] and wait for nothing.
    pub write_unit_of_work: Arc<dyn IamUnitOfWork>,
    /// Digests the request of an idempotent IAM write.
    pub request_digester: Arc<dyn RequestDigester>,
    /// Reader of the IAM role assignments.
    pub user_roles: Arc<dyn UserRoleRepository>,
    /// Reader of the stored GraphQL specification versions.
    pub graphql_specs: Arc<dyn GraphQlSpecRepository>,
    /// Reader of the subgraph registrations that a composition of the supergraph reads.
    pub subgraph_registrations: Arc<dyn SubgraphRegistrationRepository>,
    /// Reader of the stored `OpenAPI` specification versions.
    pub openapi_specs: Arc<dyn OpenApiSpecRepository>,
    /// Reader of the GraphQL permission catalogue.
    pub graphql_permissions: Arc<dyn GraphQlPermissionRepository>,
    /// Reader of the REST permission catalogue.
    pub rest_permissions: Arc<dyn RestPermissionRepository>,
    /// Offline verifier of User service access tokens.
    pub access_tokens: Arc<dyn AccessTokenVerifier>,
    /// Resolver of bearer credentials: memoized verification and the revocation check.
    pub tokens: Arc<dyn TokenRepository>,
    /// What the management API needs to accept `ServiceAccount` tokens of the cluster; `None`
    /// accepts none, as when `SERVICE_ACCOUNT_ALLOWLIST` is unset.
    pub service_accounts: Option<ServiceAccountAdapters>,
    /// Writer and reader of session revocations, cut-offs and consumed User service events.
    pub revocations: Arc<dyn RevocationRepository>,
    /// The longest `MAX_TOKEN_LIFETIME` ever configured, which sizes how long revocation records
    /// are kept.
    pub token_lifetime_floor: Arc<dyn TokenLifetimeFloor>,
    /// The `MAX_TOKEN_LIFETIME` of this start, raised into the floor at startup.
    pub max_token_lifetime: Duration,
    /// Health probes in the order database, cache, Kafka, access log store.
    pub probes: Vec<Arc<dyn HealthProbe>>,
    /// Bus the command handlers publish domain events to.
    pub event_bus: Arc<dyn EventBus>,
    /// Source of the current time.
    pub clock: Arc<dyn Clock>,
    /// Source of identifiers.
    pub uuid_generator: Arc<dyn UuidGenerator>,
}

/// The application could not be wired.
#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    /// The database settings are invalid.
    #[error("invalid database settings")]
    Database(#[from] sqlx::Error),
    /// A message has two handlers.
    #[error(transparent)]
    DuplicateHandler(#[from] DuplicateHandler),
    /// `JWT_PUBLIC_KEYS_FILE` holds no usable key set.
    #[error("invalid JWT_PUBLIC_KEYS_FILE")]
    KeyFile(#[from] JwtKeyFileError),
    /// The startup lock could not be taken.
    #[error("the startup lock could not be taken")]
    Lock(#[source] RepositoryError),
    /// The floor of the token lifetime could not be raised.
    #[error("the floor of the token lifetime could not be raised")]
    TokenLifetimeFloor(#[source] RepositoryError),
    /// IAM's own `OpenAPI` document could not be generated.
    #[error(transparent)]
    OwnDocument(#[from] ExportError),
    /// IAM's own specifications could not be registered.
    #[error("IAM's own specifications could not be registered")]
    Registration(#[from] iam_application::IamError),
    /// `LOKI_TENANT_ID` cannot be a header value.
    #[error("invalid LOKI_TENANT_ID")]
    AccessLogTenant(#[from] InvalidHeaderValue),
    /// The Kubernetes client that lists the gateway pods for Sync-Fence cannot be built.
    #[error("the gateway pods cannot be listed through the Kubernetes API")]
    PodDiscovery(#[from] iam_infrastructure::KubernetesSetupError),
    /// The Kubernetes client that reviews `ServiceAccount` tokens cannot be built.
    #[error("the ServiceAccount tokens cannot be reviewed through the Kubernetes API")]
    ServiceAccounts(#[source] iam_infrastructure::KubernetesSetupError),
}

/// How often the key file of `JWT_PUBLIC_KEYS_FILE` is checked for a replacement.
pub const KEY_FILE_POLL_INTERVAL: Duration = Duration::from_secs(5);

impl Adapters {
    /// The production wiring: a lazy connection pool, an in-process cache behind the cache
    /// probe and the in-process event bus.
    ///
    /// Nothing here touches the network; the first connection is made by the first request that
    /// needs it.
    ///
    /// # Errors
    ///
    /// Returns [`BootstrapError::Database`] when the database URL cannot be parsed and
    /// [`BootstrapError::KeyFile`] when the key file no longer holds a valid key set.
    pub fn connect(config: &Config) -> Result<Self, BootstrapError> {
        let (pool, wired) = wired(config)?;
        Ok(Self {
            repository: Arc::new(PgExampleApiResourceRepository::new(pool.clone())),
            policy_epochs: Arc::new(PgPolicyEpochRepository::new(pool.clone())),
            policy_reads: Arc::new(PgPolicyReadRepository::new(pool.clone())),
            bulk_operations: Arc::new(PgBulkOperationRepository::new(pool.clone())),
            bulk_targets: Arc::new(PgBulkRoleTargetStore::new(pool.clone())),
            bulk: config.bulk,
            policy_inventory: Arc::new(PgPolicyStateInventory::new(pool.clone())),
            policy_tail: Arc::new(KrafkaPolicyLogTail::new(config.kafka.clone())),
            security_audit_log: Arc::new(PgSecurityAuditLog::new(pool.clone())),
            rejected_attempts: Arc::new(BufferedRejectedAttemptLog::new()),
            startup_lock: Arc::new(PgStartupLock::new(pool.clone())),
            iam_namespace: config.iam_namespace.clone(),
            singleton_leadership: Arc::new(AdvisoryLockLeadership::new(pool.clone())),
            maintenance_store: maintenance_store(config, &pool),
            expired_revocations: Arc::new(PgMaintenanceStore::new(pool.clone())),
            task_states: Arc::new(PgTaskStateRepository::new(pool.clone())),
            maintenance: config.maintenance,
            outbox_relay: Some(wired.outbox_relay),
            change_receipts: Arc::new(PgChangeReceiptRepository::new(pool.clone())),
            idempotency_records: Arc::new(PgIdempotencyRepository::new(pool.clone())),
            roles: Arc::new(PgRoleRepository::new(pool.clone())),
            upstreams: Arc::new(PgUpstreamRepository::new(pool.clone())),
            routes: Arc::new(PgRouteRepository::new(pool.clone())),
            rate_policies: Arc::new(PgRatePolicyRepository::new(pool.clone())),
            trusted_documents: Arc::new(PgTrustedDocumentRepository::new(pool.clone())),
            propagation: Some(wired.propagation),
            user_events: wired.user_events,
            unit_of_work: wired.unit_of_work,
            write_unit_of_work: wired.write_unit_of_work,
            request_digester: Arc::new(Sha256RequestDigester),
            user_roles: Arc::new(PgUserRoleRepository::new(pool.clone())),
            graphql_specs: Arc::new(PgGraphQlSpecRepository::new(pool.clone())),
            subgraph_registrations: Arc::new(PgSubgraphRegistrationRepository::new(pool.clone())),
            openapi_specs: Arc::new(PgOpenApiSpecRepository::new(pool.clone())),
            graphql_permissions: Arc::new(PgGraphQlPermissionRepository::new(pool.clone())),
            rest_permissions: Arc::new(PgRestPermissionRepository::new(pool.clone())),
            tokens: wired.tokens,
            service_accounts: wired.service_accounts,
            revocations: Arc::new(PgRevocationRepository::new(pool.clone())),
            token_lifetime_floor: Arc::new(PgTokenLifetimeFloor::new(pool.clone())),
            max_token_lifetime: config.tokens.jwt.lifetime.max_lifetime(),
            access_tokens: wired.access_tokens,
            probes: probes(pool, Arc::clone(&wired.access_log_query)),
            access_log_query: wired.access_log_query,
            event_bus: event_bus(),
            clock: wired.clock,
            uuid_generator: Arc::new(UuidV7Generator),
        })
    }

    /// Replaces the probe of the same dependency; the order and the other probes are kept.
    #[must_use]
    pub fn with_probe(mut self, probe: Arc<dyn HealthProbe>) -> Self {
        let dependency = probe.dependency();
        let position = self
            .probes
            .iter()
            .position(|slot| slot.dependency() == dependency);
        if let Some(slot) = position.and_then(|index| self.probes.get_mut(index)) {
            *slot = probe;
        }
        self
    }
}

/// The adapters that are built from the Sync-Fence coordinator, and the two that can fail to build.
struct Wired {
    outbox_relay: OutboxRelayAdapters,
    service_accounts: Option<ServiceAccountAdapters>,
    clock: Arc<dyn Clock>,
    propagation: PropagationAdapters,
    user_events: Option<UserEventAdapters>,
    unit_of_work: Arc<dyn IamUnitOfWork>,
    write_unit_of_work: Arc<dyn IamUnitOfWork>,
    access_tokens: Arc<dyn AccessTokenVerifier>,
    tokens: Arc<dyn TokenRepository>,
    access_log_query: Arc<dyn AccessLogQuery>,
}

/// Builds the lazy pool, the system clock, the fence, the adapters that share it, the verifier and
/// the repository of the access tokens and the reader of the access log.
///
/// # Errors
///
/// [`BootstrapError`] when the database URL cannot be parsed, or the pods, the key file or the log
/// store cannot be set up.
fn wired(config: &Config) -> Result<(sqlx::PgPool, Wired), BootstrapError> {
    let pool = connect_lazy(&config.database)?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let fence = sync_fence::coordinator(config)?;
    let (propagation, user_events) = user_events::wire(config, &fence, &pool);
    let (unit_of_work, write_unit_of_work) = units_of_work(config, &pool, &clock, fence);
    let access_tokens = access_token_verifier(config, Arc::clone(&clock))?;
    let wired = Wired {
        outbox_relay: OutboxRelayAdapters::connect(config, &pool)?,
        service_accounts: service_accounts::wire(config, &KubernetesSettings::in_cluster(), &pool)?,
        tokens: token_repository(config, Arc::clone(&access_tokens), &clock, &pool),
        access_tokens,
        access_log_query: access_log_query(&config.access_log_query, config.app_env)?,
        clock,
        propagation,
        user_events,
        unit_of_work,
        write_unit_of_work,
    };
    Ok((pool, wired))
}

/// The maintenance store, publishing to the events topic of the configuration.
fn maintenance_store(config: &Config, pool: &sqlx::PgPool) -> Arc<dyn MaintenanceStore> {
    Arc::new(
        PgMaintenanceStore::new(pool.clone()).with_events_topic(config.kafka.events_topic.clone()),
    )
}

/// The unit of work over PostgreSQL, and the one of the published and fenced writes.
type UnitsOfWork = (Arc<dyn IamUnitOfWork>, Arc<dyn IamUnitOfWork>);

/// The unit of work over PostgreSQL and the one of the published and fenced writes that wraps it,
/// fenced by `fence`.
fn units_of_work(
    config: &Config,
    pool: &sqlx::PgPool,
    clock: &Arc<dyn Clock>,
    fence: sync_fence::Fence,
) -> UnitsOfWork {
    let unit_of_work: Arc<dyn IamUnitOfWork> = Arc::new(
        PgIamUnitOfWork::new(pool.clone())
            .with_policy_topic(config.kafka.policy_topic.clone())
            .with_events_topic(config.kafka.events_topic.clone()),
    );
    let (coordinator, boot_clock) = fence;
    let write_unit_of_work: Arc<dyn IamUnitOfWork> = Arc::new(
        PublishingUnitOfWork::new(
            Arc::clone(&unit_of_work),
            Arc::new(PgPropagationStore::new(pool.clone())),
            Arc::clone(clock),
            config.relay.publish_wait_timeout,
        )
        .with_sync_fence(coordinator, boot_clock),
    );
    (unit_of_work, write_unit_of_work)
}

/// The production probes: PostgreSQL over `pool`, an in-process cache and the ready endpoint of the
/// access log store. Kafka is not one of them: a request only writes to the outbox, so an outage of
/// the brokers must not take the API out of rotation; the relay judges the state topic itself
/// (ADR 0006).
fn probes(
    pool: sqlx::PgPool,
    access_log_query: Arc<dyn AccessLogQuery>,
) -> Vec<Arc<dyn HealthProbe>> {
    let cache = Arc::new(MokaCache::new());
    vec![
        Arc::new(PostgresProbe::new(pool)),
        Arc::new(CacheProbe::new(cache)),
        Arc::new(AccessLogStoreProbe::new(access_log_query)),
    ]
}

/// The JWT verifier over the keys of `JWT_PUBLIC_KEYS_FILE`, with a watcher that reloads the file
/// every [`KEY_FILE_POLL_INTERVAL`] when it changed; the watcher ends with the verifier.
///
/// # Errors
///
/// Returns [`BootstrapError::KeyFile`] when the file holds no valid key set.
pub fn access_token_verifier(
    config: &Config,
    clock: Arc<dyn Clock>,
) -> Result<Arc<dyn AccessTokenVerifier>, BootstrapError> {
    let tokens = &config.tokens;
    let verifier = Arc::new(JwtAccessTokenVerifier::from_file(
        &tokens.public_keys_file,
        &tokens.jwt,
        clock,
    )?);
    drop(verifier.watch(KEY_FILE_POLL_INTERVAL));
    Ok(verifier)
}

/// The token repository over `verifier`: a memo sized by `TOKEN_MEMO_CAPACITY` and
/// `TOKEN_MEMO_MAX_TTL` on the `Clock` port, and the revocation state read from PostgreSQL.
#[must_use]
pub fn token_repository(
    config: &Config,
    verifier: Arc<dyn AccessTokenVerifier>,
    clock: &Arc<dyn Clock>,
    pool: &sqlx::PgPool,
) -> Arc<dyn TokenRepository> {
    let memo: Arc<dyn TokenMemo> =
        Arc::new(MokaTokenMemo::new(config.tokens.memo, Arc::clone(clock)));
    let revocations: Arc<dyn RevocationView> = Arc::new(PgRevocationView::new(pool.clone()));
    Arc::new(CachingTokenRepository::new(verifier, memo, revocations))
}

/// The in-process event bus with every subscriber registered.
#[must_use]
pub fn event_bus() -> Arc<dyn EventBus> {
    Arc::new(InMemoryEventBus::new().subscribe(AuditExampleApiResourceCreated))
}

/// Registers the command handlers of the example context.
fn register_commands(
    bus: InMemoryCommandBus,
    create: CreateExampleApiResourceHandler,
) -> Result<InMemoryCommandBus, BootstrapError> {
    Ok(bus.register(create)?)
}

/// Registers the query handlers of the example context and of the IAM context.
fn register_queries(
    bus: InMemoryQueryBus,
    repository: &Arc<dyn ExampleApiResourceRepository>,
    policy_epochs: &Arc<dyn PolicyEpochRepository>,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetExampleApiResourceHandler::new(Arc::clone(repository));
    let list = ListExampleApiResourcesHandler::new(Arc::clone(repository));
    let policy_epoch = GetPolicyEpochQueryHandler::new(Arc::clone(policy_epochs));
    Ok(bus.register(get)?.register(list)?.register(policy_epoch)?)
}

/// Registers the command handlers of the IAM roles.
fn register_role_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
    guard: &Arc<GuardedUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let create = CreateRoleCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let update = UpdateRoleCommandHandler::new(
        Arc::clone(&adapters.roles),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.rejected_attempts),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let delete = DeleteRoleCommandHandler::new(
        DeleteRoleReads {
            roles: Arc::clone(&adapters.roles),
            user_roles: Arc::clone(&adapters.user_roles),
            rejected_attempts: Arc::clone(&adapters.rejected_attempts),
        },
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    )
    .with_bulk(BulkDeletionPath {
        operations: Arc::clone(&adapters.bulk_operations),
        targets: Arc::clone(&adapters.bulk_targets),
        chunker: adapters.bulk.chunker,
        guard: Arc::clone(guard),
    });
    let set_permissions = SetRolePermissionsCommandHandler::new(
        SetRolePermissionsReads {
            roles: Arc::clone(&adapters.roles),
            graphql_permissions: Arc::clone(&adapters.graphql_permissions),
            rest_permissions: Arc::clone(&adapters.rest_permissions),
            rejected_attempts: Arc::clone(&adapters.rejected_attempts),
            user_roles: Arc::clone(&adapters.user_roles),
        },
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus
        .register(create)?
        .register(update)?
        .register(delete)?
        .register(set_permissions)?)
}

/// Registers the query handlers of the IAM roles.
fn register_role_queries(
    bus: InMemoryQueryBus,
    roles: &Arc<dyn RoleRepository>,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetRoleQueryHandler::new(Arc::clone(roles));
    let list = ListRolesQueryHandler::new(Arc::clone(roles));
    let permissions = GetRolePermissionsQueryHandler::new(Arc::clone(roles));
    Ok(bus.register(get)?.register(list)?.register(permissions)?)
}

/// Registers the command handlers of the rate policies of the gateway configuration.
fn register_rate_policy_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let create = CreateRatePolicyCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let update = UpdateRatePolicyCommandHandler::new(
        Arc::clone(&adapters.rate_policies),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let delete = DeleteRatePolicyCommandHandler::new(
        Arc::clone(&adapters.rate_policies),
        Arc::clone(&adapters.routes),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(create)?.register(update)?.register(delete)?)
}

/// Registers the command handlers of the session revocations and the global token cut-off.
fn register_revocation_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let sessions = RevokeSessionsCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.token_lifetime_floor),
        adapters.max_token_lifetime,
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let global = SetGlobalTokenCutoffCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(sessions)?.register(global)?)
}

/// Registers the command handler of the policy resync.
fn register_resync_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let resync = ResyncPolicyCommandHandler::new(ResyncPolicyPorts {
        epochs: Arc::clone(&adapters.policy_epochs),
        inventory: Arc::clone(&adapters.policy_inventory),
        topic: PolicyTopicHead::new(
            Arc::clone(&adapters.policy_tail),
            Arc::new(JsonStateRecordCodec),
        ),
        unit_of_work: Arc::clone(unit_of_work),
        clock: Arc::clone(&adapters.clock),
        ids: Arc::clone(&adapters.uuid_generator),
    });
    Ok(bus.register(resync)?)
}

/// Registers the query handlers of the rate policies of the gateway configuration.
fn register_rate_policy_queries(
    bus: InMemoryQueryBus,
    rate_policies: &Arc<dyn RatePolicyRepository>,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetRatePolicyQueryHandler::new(Arc::clone(rate_policies));
    let list = ListRatePoliciesQueryHandler::new(Arc::clone(rate_policies));
    Ok(bus.register(get)?.register(list)?)
}

/// Registers the command handlers of the upstreams of the gateway configuration.
fn register_upstream_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
    own_namespace: Option<&str>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let create = CreateUpstreamCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.rejected_attempts),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    )
    .with_own_namespace(own_namespace.map(str::to_owned));
    let update = UpdateUpstreamCommandHandler::new(
        Arc::clone(&adapters.upstreams),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.rejected_attempts),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    )
    .with_own_namespace(own_namespace.map(str::to_owned));
    let delete = DeleteUpstreamCommandHandler::new(
        DeleteUpstreamPorts {
            upstreams: Arc::clone(&adapters.upstreams),
            routes: Arc::clone(&adapters.routes),
            unit_of_work: Arc::clone(unit_of_work),
            rejected_attempts: Arc::clone(&adapters.rejected_attempts),
        },
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(create)?.register(update)?.register(delete)?)
}

/// The ports that the commands and the dry run of the routes read and write.
fn route_ports(adapters: &Adapters, unit_of_work: &Arc<dyn IamUnitOfWork>) -> RoutePorts {
    RoutePorts {
        upstreams: Arc::clone(&adapters.upstreams),
        rate_policies: Arc::clone(&adapters.rate_policies),
        routes: Arc::clone(&adapters.routes),
        compiler: Arc::new(MatchitRouteTableCompiler),
        policies: Arc::clone(&adapters.policy_reads),
        unit_of_work: Arc::clone(unit_of_work),
        rejected_attempts: Arc::clone(&adapters.rejected_attempts),
        review: route_review(adapters),
    }
}

/// The reviewed routes of the trusted `ServiceAccounts`; none without a trusted account.
fn route_review(adapters: &Adapters) -> Arc<RouteReview> {
    adapters
        .service_accounts
        .as_ref()
        .map_or_else(Arc::default, |accounts| Arc::clone(&accounts.routes))
}

/// Registers the command handlers of the routes of the gateway configuration; a route
/// configuration holds at most `max_routes` routes.
fn register_route_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
    max_routes: usize,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let ports = || route_ports(adapters, unit_of_work);
    let apply = ApplyRouteConfigurationCommandHandler::new(
        ports(),
        max_routes,
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let create = CreateRouteCommandHandler::new(
        ports(),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let update = UpdateRouteCommandHandler::new(
        ports(),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let delete = DeleteRouteCommandHandler::new(
        DeleteRoutePorts {
            routes: Arc::clone(&adapters.routes),
            unit_of_work: Arc::clone(unit_of_work),
            rejected_attempts: Arc::clone(&adapters.rejected_attempts),
            review: route_review(adapters),
        },
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus
        .register(create)?
        .register(update)?
        .register(delete)?
        .register(apply)?)
}

/// Registers the query handlers of the routes of the gateway configuration; the dry run of a route
/// configuration accepts at most `max_routes` routes.
fn register_route_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
    max_routes: usize,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let routes = &adapters.routes;
    let get = GetRouteQueryHandler::new(Arc::clone(routes));
    let list = ListRoutesQueryHandler::new(Arc::clone(routes));
    let configuration = GetRouteConfigurationQueryHandler::new(Arc::clone(routes));
    let preview = PreviewRouteConfigurationQueryHandler::new(
        route_ports(adapters, unit_of_work),
        max_routes,
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus
        .register(get)?
        .register(list)?
        .register(configuration)?
        .register(preview)?)
}

/// Registers the query handlers of the upstreams of the gateway configuration.
fn register_upstream_queries(
    bus: InMemoryQueryBus,
    upstreams: &Arc<dyn UpstreamRepository>,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetUpstreamQueryHandler::new(Arc::clone(upstreams));
    let list = ListUpstreamsQueryHandler::new(Arc::clone(upstreams));
    Ok(bus.register(get)?.register(list)?)
}

/// Registers the query handlers that read the security audit log and verify its chain; each one
/// appends the record of its own read to the log.
fn register_security_audit_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let search = GetSecurityAuditEventsQueryHandler::new(
        Arc::clone(&adapters.security_audit_log),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let get = GetSecurityAuditEventQueryHandler::new(
        Arc::clone(&adapters.security_audit_log),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let verify = VerifySecurityAuditChainQueryHandler::new(
        Arc::clone(&adapters.security_audit_log),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(search)?.register(get)?.register(verify)?)
}

/// Registers the query handlers that read the access decisions from the log store; each one appends
/// the record of its own read to the security audit log.
fn register_access_decision_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
    config: &Config,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let search = GetAccessDecisionsQueryHandler::new(
        Arc::clone(&adapters.access_log_query),
        Arc::clone(&adapters.security_audit_log),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
        (
            SearchBounds {
                max_range: config.access_log_query.max_range,
                hot_retention: config.access_log_query.hot_retention,
            },
            cursor_seal(&config.access_log_query),
        ),
    );
    let get = GetAccessDecisionQueryHandler::new(
        Arc::clone(&adapters.access_log_query),
        Arc::clone(&adapters.security_audit_log),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(search)?.register(get)?)
}

/// The seal of the access decision cursors: the HMAC key of `ACCESS_LOG_CURSOR_KEY` so that every
/// replica opens the cursors of the others, or a random key of this process when it is not set.
fn cursor_seal(settings: &AccessLogQuerySettings) -> Arc<dyn CursorSeal> {
    let seal = settings
        .cursor_key
        .as_ref()
        .map_or_else(HmacCursorSeal::random, |key| {
            HmacCursorSeal::new(key.as_bytes())
        });
    Arc::new(seal)
}

/// Registers the query handlers that read session revocations and token cut-offs.
fn register_revocation_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let revocations = &adapters.revocations;
    let get = GetSessionRevocationQueryHandler::new(Arc::clone(revocations));
    let list = ListSessionRevocationsQueryHandler::new(Arc::clone(revocations));
    let user = GetUserTokenCutoffQueryHandler::new(
        Arc::clone(revocations),
        Arc::clone(&adapters.security_audit_log),
    );
    let global = GetGlobalTokenCutoffQueryHandler::new(Arc::clone(revocations));
    Ok(bus
        .register(get)?
        .register(list)?
        .register(user)?
        .register(global)?)
}

/// Registers the query handlers that read the result of an IAM write: its change receipt and the
/// idempotent replay of a repeated write.
fn register_change_queries(
    bus: InMemoryQueryBus,
    change_receipts: &Arc<dyn ChangeReceiptRepository>,
    idempotency_records: &Arc<dyn IdempotencyRepository>,
    clock: &Arc<dyn Clock>,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let receipt = GetChangeReceiptQueryHandler::new(Arc::clone(change_receipts));
    let replay = GetIdempotentReplayQueryHandler::new(
        Arc::clone(idempotency_records),
        Arc::clone(change_receipts),
        Arc::clone(clock),
    );
    Ok(bus.register(receipt)?.register(replay)?)
}

/// Registers the handlers that resolve bearer tokens: the one that authenticates the callers of
/// IAM's own API, and the one behind the token-resolution operation.
///
/// Both resolve tokens through the token repository; only the first accepts the `ServiceAccount`
/// tokens of the allow-list and applies the caller rule of `JWT_CALLER_AUDIENCE` and
/// `JWT_SERVICE_TOKEN_MAX_LIFETIME`.
fn register_token_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
    config: &Config,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let resolve = ResolveTokenQueryHandler::new(
        service_accounts::caller_tokens(adapters, config),
        config.tokens.callers.clone(),
    );
    let subject = ResolveSubjectTokenQueryHandler::new(Arc::clone(&adapters.tokens));
    Ok(bus.register(resolve)?.register(subject)?)
}

/// The decision path over the ports of the application: the access-validation operations and the
/// authorization of IAM's own operations share its rule.
fn decision_service(adapters: &Adapters) -> Arc<AccessDecisionService> {
    Arc::new(AccessDecisionService::new(
        Arc::clone(&adapters.tokens),
        ServiceCatalogLoader::new(Arc::clone(&adapters.policy_reads)),
        Arc::clone(&adapters.policy_reads),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    ))
}

/// Registers the command handler that offers the refusals of IAM's operations to the buffer of the
/// audit log.
fn register_rejected_attempt_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let record = RecordRejectedAttemptCommandHandler::new(
        Arc::clone(&adapters.rejected_attempts),
        Arc::clone(&adapters.clock),
    );
    Ok(bus.register(record)?)
}

/// Registers the handlers behind the access-validation operations, single and batch.
///
/// The decision path reads the subject's token through the token repository and the catalogue and
/// the policy of the subject through the policy read repository, with the `Clock` and
/// `UuidGenerator` ports of the application; the handler reads the policy epoch for a
/// `minPolicyVersion`.
fn register_access_validation_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let decisions = decision_service(adapters);
    let validate = ValidateAccessQueryHandler::new(
        Arc::clone(&decisions),
        Arc::clone(&adapters.policy_epochs),
    );
    let batch = ValidateAccessBatchQueryHandler::new(
        decisions,
        Arc::clone(&adapters.policy_epochs),
        Arc::clone(&adapters.tokens),
    );
    Ok(bus.register(validate)?.register(batch)?)
}

/// Registers the command handler that loads GraphQL specifications.
fn register_graphql_spec_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let load = LoadGraphQlSpecCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::new(AsyncGraphQlSchemaParser),
        Arc::clone(&adapters.request_digester),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(load)?)
}

/// Registers the query handlers that read GraphQL specifications: the lookup of an identical upload,
/// the version with its diff, the version alone and the list of versions.
fn register_graphql_spec_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let find = FindGraphQlSpecQueryHandler::new(Arc::clone(&adapters.graphql_specs));
    let diff = GetGraphQlSpecDiffQueryHandler::new(
        Arc::clone(&adapters.graphql_specs),
        Arc::clone(&adapters.roles),
    );
    let one = GetGraphQlSpecQueryHandler::new(Arc::clone(&adapters.graphql_specs));
    let list = GetGraphQlSpecsQueryHandler::new(Arc::clone(&adapters.graphql_specs));
    Ok(bus
        .register(find)?
        .register(diff)?
        .register(one)?
        .register(list)?)
}

/// Registers the command handlers that activate and retire GraphQL specifications; both compose
/// the supergraph when the service is a registered subgraph.
fn register_graphql_activation_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let reads = ActivationReads {
        specs: Arc::clone(&adapters.graphql_specs),
        permissions: Arc::clone(&adapters.graphql_permissions),
        roles: Arc::clone(&adapters.roles),
        policy_epochs: Arc::clone(&adapters.policy_epochs),
        supergraph: Arc::new(ComposeSupergraph::new(CompositionPorts {
            registrations: Arc::clone(&adapters.subgraph_registrations),
            specs: Arc::clone(&adapters.graphql_specs),
            parser: Arc::new(AsyncGraphQlSubgraphParser),
            hasher: Arc::new(Sha256ContentHasher),
        })),
    };
    let activate = CreateGraphQlPermissionsCommandHandler::new(
        reads.clone(),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let retire = RetireGraphQlSpecCommandHandler::new(
        reads,
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(activate)?.register(retire)?)
}

/// Registers the query handler that reads the keys an activation of a GraphQL specification created.
fn register_graphql_activation_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let created =
        GetGraphQlPermissionsCreatedQueryHandler::new(Arc::clone(&adapters.graphql_permissions));
    Ok(bus.register(created)?)
}

/// Registers the query handlers that read the GraphQL permission catalogue: the list and one entry.
fn register_graphql_permission_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let reads = PermissionReads {
        permissions: Arc::clone(&adapters.graphql_permissions),
        specs: Arc::clone(&adapters.graphql_specs),
        roles: Arc::clone(&adapters.roles),
    };
    let list = GetGraphQlPermissionsQueryHandler::new(reads.clone());
    let one = GetGraphQlPermissionQueryHandler::new(reads);
    Ok(bus.register(list)?.register(one)?)
}

/// Registers the query handlers that read the REST permission catalogue.
fn register_rest_permission_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let reads = RestPermissionReads {
        permissions: Arc::clone(&adapters.rest_permissions),
        specs: Arc::clone(&adapters.openapi_specs),
        roles: Arc::clone(&adapters.roles),
    };
    let list = GetRestPermissionsQueryHandler::new(reads.clone());
    let one = GetRestPermissionQueryHandler::new(reads);
    Ok(bus.register(list)?.register(one)?)
}

/// Registers the command handler that activates `OpenAPI` specifications.
fn register_rest_activation_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let reads = RestActivationReads {
        specs: Arc::clone(&adapters.openapi_specs),
        permissions: Arc::clone(&adapters.rest_permissions),
        roles: Arc::clone(&adapters.roles),
        policy_epochs: Arc::clone(&adapters.policy_epochs),
    };
    let activate = CreateRestPermissionsCommandHandler::new(
        reads.clone(),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let retire = RetireOpenApiSpecCommandHandler::new(
        reads,
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(activate)?.register(retire)?)
}

/// Registers the query handler that reads the keys an activation of an `OpenAPI` specification
/// created.
fn register_rest_activation_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let created =
        GetRestPermissionsCreatedQueryHandler::new(Arc::clone(&adapters.rest_permissions));
    Ok(bus.register(created)?)
}

/// Registers the command handler that loads `OpenAPI` specifications.
fn register_openapi_spec_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let load = LoadOpenApiSpecCommandHandler::new(
        Arc::clone(unit_of_work),
        Arc::new(JsonOpenApiDocumentParser),
        Arc::clone(&adapters.request_digester),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(load)?)
}

/// Registers the query handlers that read `OpenAPI` specifications: the lookup of an identical
/// upload, the version with its diff, the version alone and the list of versions.
fn register_openapi_spec_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let find = FindOpenApiSpecQueryHandler::new(Arc::clone(&adapters.openapi_specs));
    let diff = GetOpenApiSpecDiffQueryHandler::new(
        Arc::clone(&adapters.openapi_specs),
        Arc::clone(&adapters.roles),
    );
    let one = GetOpenApiSpecQueryHandler::new(Arc::clone(&adapters.openapi_specs));
    let list = GetOpenApiSpecsQueryHandler::new(Arc::clone(&adapters.openapi_specs));
    Ok(bus
        .register(find)?
        .register(diff)?
        .register(one)?
        .register(list)?)
}

/// Registers the command handlers of the IAM role assignments.
fn register_user_role_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let assign = AssignUserRoleCommandHandler::new(
        Arc::clone(&adapters.roles),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let update = UpdateUserRoleCommandHandler::new(
        Arc::clone(&adapters.user_roles),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let revoke = RevokeUserRoleCommandHandler::new(
        RevokeUserRoleReads {
            user_roles: Arc::clone(&adapters.user_roles),
            roles: Arc::clone(&adapters.roles),
        },
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(assign)?.register(update)?.register(revoke)?)
}

/// Registers the query handlers of the IAM role assignments and of the effective permissions of a
/// user, which `iam-control` composes from PostgreSQL through the policy read repository.
fn register_user_role_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetUserRoleQueryHandler::new(
        Arc::clone(&adapters.user_roles),
        Arc::clone(&adapters.roles),
    );
    let list = ListUserRolesQueryHandler::new(
        Arc::clone(&adapters.user_roles),
        Arc::clone(&adapters.roles),
        Arc::clone(&adapters.clock),
    );
    let effective = GetUserRolePermissionsQueryHandler::new(
        Arc::clone(&adapters.policy_reads),
        Arc::clone(&adapters.roles),
        Arc::clone(&adapters.clock),
    );
    let bulk = GetBulkOperationQueryHandler::new(Arc::clone(&adapters.bulk_operations));
    let bulk_list = ListBulkOperationsQueryHandler::new(Arc::clone(&adapters.bulk_operations));
    Ok(bus
        .register(get)?
        .register(list)?
        .register(effective)?
        .register(bulk)?
        .register(bulk_list)?)
}

/// The unit of work of the administrative writes: it runs the escalation and specification-scope
/// guards of a change against the stored policy of its actor before it commits, and the safeguard
/// of the last administrator after them. A refusal of a guard or of the safeguard goes to the
/// bounded buffer of rejected attempts, never synchronously to the audit chain (FR-49).
fn guarded_unit_of_work(adapters: &Adapters) -> Arc<GuardedUnitOfWork> {
    let safeguard = AdministratorSafeguard::new(
        SafeguardPorts {
            roles: Arc::clone(&adapters.roles),
            user_roles: Arc::clone(&adapters.user_roles),
            rejected_attempts: Arc::clone(&adapters.rejected_attempts),
            startup_lock: Arc::clone(&adapters.startup_lock),
        },
        Arc::clone(&adapters.clock),
    );
    Arc::new(GuardedUnitOfWork::new(
        Arc::clone(&adapters.write_unit_of_work),
        GuardReads {
            policy: Arc::clone(&adapters.policy_reads),
            roles: Arc::clone(&adapters.roles),
            rest_permissions: Arc::clone(&adapters.rest_permissions),
            graphql_permissions: Arc::clone(&adapters.graphql_permissions),
            rejected_attempts: Arc::clone(&adapters.rejected_attempts),
        },
        Arc::new(safeguard),
        Arc::clone(&adapters.clock),
    ))
}

/// The command bus and the query bus of the service.
type Buses = (Arc<dyn CommandBus>, Arc<dyn QueryBus>);

/// The command bus and the query bus with every handler registered.
fn register_buses(adapters: &Adapters, config: &Config) -> Result<Buses, BootstrapError> {
    let create = CreateExampleApiResourceHandler::new(
        Arc::clone(&adapters.repository),
        Arc::clone(&adapters.event_bus),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let commands = register_commands(InMemoryCommandBus::new(), create)?;
    let guard = guarded_unit_of_work(adapters);
    let guarded: Arc<dyn IamUnitOfWork> = Arc::<GuardedUnitOfWork>::clone(&guard);
    let commands = register_role_commands(commands, adapters, &guarded, &guard)?;
    let namespace = config.iam_namespace.as_deref();
    let commands = register_upstream_commands(commands, adapters, &guarded, namespace)?;
    let max_routes = config.route_configuration_max_routes;
    let commands = register_route_commands(commands, adapters, &guarded, max_routes)?;
    let commands = register_rate_policy_commands(commands, adapters, &guarded)?;
    let commands = trusted_documents::register_commands(commands, adapters, &guarded)?;
    let commands = subgraphs::register_commands(commands, adapters, &guarded)?;
    let commands = register_resync_commands(commands, adapters, &guarded)?;
    let commands = register_revocation_commands(commands, adapters, &guarded)?;
    let commands = register_graphql_spec_commands(commands, adapters, &guarded)?;
    let commands = register_graphql_activation_commands(commands, adapters, &guarded)?;
    let commands = register_openapi_spec_commands(commands, adapters, &guarded)?;
    let commands = register_rest_activation_commands(commands, adapters, &guarded)?;
    let commands = register_user_role_commands(commands, adapters, &guarded)?;
    let commands = register_rejected_attempt_commands(commands, adapters)?;
    let queries = InMemoryQueryBus::new();
    let queries = register_queries(queries, &adapters.repository, &adapters.policy_epochs)?;
    let (receipts, keys) = (&adapters.change_receipts, &adapters.idempotency_records);
    let queries = register_change_queries(queries, receipts, keys, &adapters.clock)?;
    let queries = register_role_queries(queries, &adapters.roles)?;
    let queries = register_upstream_queries(queries, &adapters.upstreams)?;
    let queries = register_route_queries(queries, adapters, &guarded, max_routes)?;
    let queries = register_rate_policy_queries(queries, &adapters.rate_policies)?;
    let queries = trusted_documents::register_queries(queries, adapters)?;
    let queries = subgraphs::register_queries(queries, adapters)?;
    let queries = register_graphql_spec_queries(queries, adapters)?;
    let queries = register_graphql_activation_queries(queries, adapters)?;
    let queries = register_graphql_permission_queries(queries, adapters)?;
    let queries = register_openapi_spec_queries(queries, adapters)?;
    let queries = register_rest_activation_queries(queries, adapters)?;
    let queries = register_rest_permission_queries(queries, adapters)?;
    let queries = register_user_role_queries(queries, adapters)?;
    let queries = register_security_audit_queries(queries, adapters)?;
    let queries = register_access_decision_queries(queries, adapters, config)?;
    let queries = register_revocation_queries(queries, adapters)?;
    let queries = register_propagation_queries(queries, adapters)?;
    let queries = register_token_queries(queries, adapters, config)?;
    let queries = register_access_validation_queries(queries, adapters)?;
    Ok((Arc::new(commands), Arc::new(queries)))
}

/// The buses of the registration: the loads and activations of both kinds of specification and the
/// lookups of an identical version.
fn registration_buses(adapters: &Adapters) -> Result<Buses, BootstrapError> {
    let bus = InMemoryCommandBus::new();
    let commands = register_graphql_spec_commands(bus, adapters, &adapters.unit_of_work)?;
    let commands =
        register_graphql_activation_commands(commands, adapters, &adapters.unit_of_work)?;
    let commands = register_openapi_spec_commands(commands, adapters, &adapters.unit_of_work)?;
    let commands = register_rest_activation_commands(commands, adapters, &adapters.unit_of_work)?;
    let find_graphql = FindGraphQlSpecQueryHandler::new(Arc::clone(&adapters.graphql_specs));
    let find_openapi = FindOpenApiSpecQueryHandler::new(Arc::clone(&adapters.openapi_specs));
    let queries = InMemoryQueryBus::new()
        .register(find_graphql)?
        .register(find_openapi)?;
    Ok((Arc::new(commands), Arc::new(queries)))
}

/// Registers IAM's own specifications in its catalogue: the operations of the generated `OpenAPI`
/// document tagged `iam` and the GraphQL operations that IAM owns, as `system:startup`.
///
/// The registration is additive and idempotent by content hash. It runs under a PostgreSQL
/// transaction-level advisory lock, so of several instances that start together one registers and
/// the others find the active version. `service serve` calls it after [`Adapters::connect`], and
/// so does every test that builds the application from the adapters.
///
/// # Errors
///
/// Returns [`BootstrapError::Lock`] when the lock cannot be taken,
/// [`BootstrapError::OwnDocument`] when the document cannot be generated,
/// [`BootstrapError::DuplicateHandler`] when a message has two handlers and
/// [`BootstrapError::Registration`] when the database refuses the registration.
pub async fn register_iam_specs(adapters: &Adapters) -> Result<(), BootstrapError> {
    adapters
        .token_lifetime_floor
        .raise_to(adapters.max_token_lifetime)
        .await
        .map_err(BootstrapError::TokenLifetimeFloor)?;
    let command = RegisterOwnSpecsCommand {
        openapi_document: openapi::iam_document()?,
        graphql_sdl: schema::iam_sdl(),
    };
    register_iam_documents(adapters, command).await
}

/// [`register_iam_specs`] for the documents of `command`: the same registration under the same
/// lock, for the tests that register the contract of another build.
///
/// # Errors
///
/// The errors of [`register_iam_specs`], except [`BootstrapError::OwnDocument`].
pub async fn register_iam_documents(
    adapters: &Adapters,
    command: RegisterOwnSpecsCommand,
) -> Result<(), BootstrapError> {
    let _lock = adapters
        .startup_lock
        .acquire(OWN_SPECIFICATIONS_LOCK)
        .await
        .map_err(BootstrapError::Lock)?;
    registration_handler(adapters)?.handle(command).await?;
    Ok(())
}

/// The handler of the registration over the buses of [`registration_buses`].
fn registration_handler(
    adapters: &Adapters,
) -> Result<RegisterOwnSpecsCommandHandler, BootstrapError> {
    let (commands, queries) = registration_buses(adapters)?;
    Ok(RegisterOwnSpecsCommandHandler::new(
        commands,
        queries,
        Arc::clone(&adapters.request_digester),
        Arc::clone(&adapters.uuid_generator),
    ))
}

/// Registers every handler, builds the command and query buses, the state, the `GraphQL` schema
/// (with the authorization of IAM's own fields) and the router with its middleware.
///
/// # Errors
///
/// Returns [`BootstrapError::DuplicateHandler`] when a message has two handlers.
pub fn router(adapters: Adapters, config: &Config) -> Result<Router, BootstrapError> {
    router_with_iam_routes(adapters, config, Router::new())
}

/// [`router`] with `iam_routes` mounted on the IAM router, behind the authentication of IAM's
/// callers.
///
/// The IAM context registers its own operations in its router, so this serves the tests that need
/// a protected route before it has one.
///
/// # Errors
///
/// Returns [`BootstrapError::DuplicateHandler`] when a message has two handlers.
pub fn router_with_iam_routes(
    adapters: Adapters,
    config: &Config,
    iam_routes: Router<AppState>,
) -> Result<Router, BootstrapError> {
    let (commands, queries) = register_buses(&adapters, config)?;
    let guard = Arc::new(IamAccessGuard::new(
        decision_service(&adapters),
        Arc::clone(&commands),
    ));
    let some_module = SomeModuleState {
        command_bus: Arc::clone(&commands),
        query_bus: Arc::clone(&queries),
        uuid_generator: Arc::clone(&adapters.uuid_generator),
    };
    let iam = IamState {
        command_bus: commands,
        query_bus: queries,
        uuid_generator: adapters.uuid_generator,
        clock: adapters.clock,
        request_digester: adapters.request_digester,
    };
    let service = HealthService::new(adapters.probes, config.health_probe_timeout);
    let health_check = HealthCheckState {
        service: Arc::new(service),
    };
    let schema = schema::builder()
        .data(some_module.clone())
        .data(iam.clone())
        .extension(IamAuthorizationExtension::new(Arc::clone(&guard)))
        .finish();
    let state = AppState {
        health_check,
        some_module,
        iam,
    };
    Ok(assemble_with_iam_routes(
        state, schema, config, iam_routes, guard,
    ))
}

pub mod gateway;

mod access_log_query;
mod access_log_store_probe;
mod administrator;
mod anti_entropy;
pub mod cluster_secrets;
mod outbox_relay;
mod propagation;
pub mod route_register;
mod service_accounts;
mod subgraphs;
mod sync_fence;
mod tasks;
mod trusted_documents;
mod user_events;

#[cfg(test)]
mod tests;
