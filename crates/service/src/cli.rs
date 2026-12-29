//! The command line of the service binary.
//!
//! Every setting is an `Option<String>` bound to its environment variable, so clap never rejects a
//! value: [`crate::config::Config::from_args`] parses and validates all of them and names the
//! variable of every problem. `--help` names each variable and never prints a value.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use shared_logging::Sensitive;

/// Service binary of the template: serves the API and runs the maintenance commands.
#[derive(Debug, Parser)]
#[command(name = "service", version, about)]
pub struct Cli {
    /// The command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// The commands of the binary.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Validate the configuration, start logging, serve until SIGTERM or SIGINT, then drain.
    Serve(ServeArgs),
    /// Wait for the database and apply the pending migrations, or revert the last one.
    Migrate(MigrateArgs),
    /// Validate the configuration of a run mode without opening a socket or contacting a dependency.
    CheckConfig(CheckConfigArgs),
    /// Run the data plane: the TLS public listener, the internal listener and the probe listener,
    /// until SIGTERM or SIGINT, then drain. It needs no database.
    Gateway(GatewayArgs),
    /// Write the REST API contract (YAML) to a file or to standard output.
    OpenapiExport(ExportArgs),
    /// Write the GraphQL schema (SDL) to a file or to standard output.
    GraphqlExport(ExportArgs),
    /// Ask a running service whether it is alive (on the loopback interface or the `APP_HOST` address).
    Healthcheck(HealthcheckArgs),
    /// The preStop hook of the gateway: ask it over loopback to leave the load balancer and wait
    /// until the removal has propagated.
    Drain(DrainArgs),
    /// Create the first IAM administrator: the system role `iam-platform-admin` and its global
    /// assignment to a user or a service principal.
    IamBootstrap(IamBootstrapArgs),
    /// Replace the routes of one service with those of its route file, through the management API;
    /// write nothing when they are equal.
    RouteRegister(RouteRegisterArgs),
}

/// The run mode a command works on: the one image runs as `iam-control` or as the gateway.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    /// `service serve`: the control plane, with the database (the default).
    #[default]
    Control,
    /// `service gateway`: the data plane, without a database.
    Gateway,
}

/// The probe that `service healthcheck --mode gateway` requests on the probe listener.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Probe {
    /// `/ping`: the process runs (the default).
    #[default]
    Live,
    /// `/internal/ready`: the pod, and its router sidecar when it has one, may receive traffic.
    Ready,
}

/// What `service migrate` does besides applying the pending migrations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub enum MigrateAction {
    /// Revert the most recently applied migration.
    Revert,
}

/// Settings of the PostgreSQL pool.
#[derive(Debug, Clone, Default, Args)]
pub struct DatabaseArgs {
    /// `postgres://` or `postgresql://` URL of the database (required).
    #[arg(long = "database-url", env = "DATABASE_URL", hide_env_values = true)]
    pub url: Option<Sensitive<String>>,
    /// The password of the user in `DATABASE_URL`, which must then hold none.
    #[arg(
        long = "database-password",
        env = "DATABASE_PASSWORD",
        hide_env_values = true
    )]
    pub database_password: Option<Sensitive<String>>,
    /// Upper bound of open connections, 1 to 100 (default 10).
    #[arg(
        long = "database-max-connections",
        env = "DATABASE_MAX_CONNECTIONS",
        hide_env_values = true
    )]
    pub max_connections: Option<String>,
    /// How long a caller waits for a free connection (default 2s).
    #[arg(
        long = "database-acquire-timeout",
        env = "DATABASE_ACQUIRE_TIMEOUT",
        hide_env_values = true
    )]
    pub acquire_timeout: Option<String>,
    /// `statement_timeout` of every connection (default 5s).
    #[arg(
        long = "database-statement-timeout",
        env = "DATABASE_STATEMENT_TIMEOUT",
        hide_env_values = true
    )]
    pub statement_timeout: Option<String>,
}

/// Which settings are read from Secrets through the Kubernetes API.
#[derive(Debug, Clone, Default, Args)]
pub struct SecretArgs {
    /// Settings to read from Secrets through the Kubernetes API before the start, as a list
    /// `VARIABLE=secret/key,...`; such a variable must not be set as well (default none).
    #[arg(
        long = "kubernetes-secrets",
        env = "KUBERNETES_SECRETS",
        hide_env_values = true
    )]
    // log-policy: the names of Secrets and of their keys, never a value
    pub kubernetes_secrets: Option<String>,
    /// The namespace of those Secrets (required with `KUBERNETES_SECRETS`).
    #[arg(
        long = "kubernetes-secrets-namespace",
        env = "KUBERNETES_SECRETS_NAMESPACE",
        hide_env_values = true
    )]
    pub kubernetes_secrets_namespace: Option<String>,
}

/// Settings of `serve` and `check-config`: every service variable.
#[derive(Debug, Clone, Default, Args)]
pub struct ServeArgs {
    /// The settings that come from Secrets.
    #[command(flatten)]
    pub secrets: SecretArgs,
    /// Deployment environment: `dev`, `test` or `prod` (default `prod`).
    #[arg(long = "app-env", env = "APP_ENV", hide_env_values = true)]
    pub app_env: Option<String>,
    /// IP address to listen on (default `0.0.0.0`).
    #[arg(long = "app-host", env = "APP_HOST", hide_env_values = true)]
    pub app_host: Option<String>,
    /// TCP port to listen on, 0 to 65535; 0 selects any free port (default 8081).
    #[arg(long = "app-port", env = "APP_PORT", hide_env_values = true)]
    pub app_port: Option<String>,
    /// `tracing` filter directives of the log output (default `info`).
    #[arg(long = "log-level", env = "LOG_LEVEL", hide_env_values = true)]
    pub log_level: Option<String>,
    /// Settings of the PostgreSQL pool.
    #[command(flatten)]
    pub database: DatabaseArgs,
    /// Timeout of one health probe (default 3s).
    #[arg(
        long = "health-probe-timeout",
        env = "HEALTH_PROBE_TIMEOUT",
        hide_env_values = true
    )]
    pub health_probe_timeout: Option<String>,
    /// Budget of one HTTP request (default 10s).
    #[arg(
        long = "http-request-timeout",
        env = "HTTP_REQUEST_TIMEOUT",
        hide_env_values = true
    )]
    pub http_request_timeout: Option<String>,
    /// Largest accepted request body in bytes, 1024 to 10485760 (default 65536).
    #[arg(
        long = "http-max-body-bytes",
        env = "HTTP_MAX_BODY_BYTES",
        hide_env_values = true
    )]
    pub http_max_body_bytes: Option<String>,
    /// How long in-flight requests may finish after a termination signal (default 10s).
    #[arg(
        long = "shutdown-grace-period",
        env = "SHUTDOWN_GRACE_PERIOD",
        hide_env_values = true
    )]
    pub shutdown_grace_period: Option<String>,
    /// Settings of the offline validation of User service access tokens.
    #[command(flatten)]
    pub tokens: TokenArgs,
    /// Settings of the `ServiceAccount` tokens the management API accepts.
    #[command(flatten)]
    pub service_accounts: ServiceAccountArgs,
    /// Settings of the control-plane Kafka connection.
    #[command(flatten)]
    pub kafka: KafkaArgs,
    /// Settings of the maintenance task.
    #[command(flatten)]
    pub maintenance: MaintenanceArgs,
    /// Settings of the outbox relay.
    #[command(flatten)]
    pub relay: RelayArgs,
    /// Settings of the anti-entropy task.
    #[command(flatten)]
    pub anti_entropy: AntiEntropyArgs,
    /// Settings of the bulk operation runner.
    #[command(flatten)]
    pub bulk: BulkArgs,
    /// Settings of the Sync-Fence coordinator.
    #[command(flatten)]
    pub sync_fence: SyncFenceArgs,
    /// Settings of the consumer of the User service events.
    #[command(flatten)]
    pub user_events: UserEventsArgs,
    /// Settings of the declarative route configuration.
    #[command(flatten)]
    pub route_configuration: RouteConfigurationArgs,
    /// Namespace IAM runs in; an upstream that targets it is refused (default: none).
    #[arg(long = "iam-namespace", env = "IAM_NAMESPACE", hide_env_values = true)]
    pub iam_namespace: Option<String>,
    /// Settings of the queries of the access decisions in Loki, and the tenant that the audit lane
    /// of the gateway shares with them.
    #[command(flatten)]
    pub access_log_query: AccessLogQueryArgs,
}

/// Settings of the consumer of the User service events of `serve` (Story 13.5).
#[derive(Debug, Clone, Default, Args)]
pub struct UserEventsArgs {
    /// The topic of the User service events; without it no consumer starts.
    #[arg(
        long = "user-events-topic",
        env = "USER_EVENTS_TOPIC",
        hide_env_values = true
    )]
    pub topic: Option<String>,
    /// The consumer group of the consumer (default `iam-control-user-events`).
    #[arg(
        long = "user-events-consumer-group",
        env = "USER_EVENTS_CONSUMER_GROUP",
        hide_env_values = true
    )]
    pub consumer_group: Option<String>,
    /// The name of the pod, from the Kubernetes downward API, which ends the client id
    /// `iam-control-user-events-<pod-name>` of the consumer (default `local`).
    #[arg(
        long = "user-events-pod-name",
        env = "POD_NAME",
        hide_env_values = true
    )]
    pub client_suffix: Option<String>,
}

/// Settings of the Sync-Fence coordinator of `serve` (Story 13.4).
#[derive(Debug, Clone, Default, Args)]
pub struct SyncFenceArgs {
    /// Added to the hard bound to give the instant at which a write in `propagated` mode returns
    /// `bounded`, a positive duration of at most 30s (default `500ms`).
    #[arg(
        long = "sync-fence-margin",
        env = "SYNC_FENCE_MARGIN",
        hide_env_values = true
    )]
    pub margin: Option<String>,
    /// How the gateway pods are found: `kubernetes` (default) or `static`.
    #[arg(
        long = "sync-fence-pod-discovery",
        env = "SYNC_FENCE_POD_DISCOVERY",
        hide_env_values = true
    )]
    pub pod_discovery: Option<String>,
    /// The pods of `static` discovery, comma-separated `name=host:port` entries (required with
    /// `static`).
    #[arg(
        long = "sync-fence-static-pods",
        env = "SYNC_FENCE_STATIC_PODS",
        hide_env_values = true
    )]
    pub static_pods: Option<String>,
    /// The namespace of the gateway pods in `kubernetes` discovery (default `iam`).
    #[arg(
        long = "gateway-namespace",
        env = "GATEWAY_NAMESPACE",
        hide_env_values = true
    )]
    pub namespace: Option<String>,
    /// The label `key=value` that every gateway pod carries, listed in `kubernetes` discovery
    /// (default `app.kubernetes.io/part-of=iam-gateway`).
    #[arg(
        long = "gateway-fleet-label",
        env = "GATEWAY_FLEET_LABEL",
        hide_env_values = true
    )]
    pub fleet_label: Option<String>,
    /// The `T_hard` of `iam-control` (default `15s`, from `3s` to `30s`); the coordinator waits for
    /// the highest one a gateway pod reports. The gateway reads the same variable.
    #[arg(
        long = "sync-fence-hard-bound",
        env = "FRESHNESS_HARD_BOUND",
        hide_env_values = true
    )]
    pub hard_bound: Option<String>,
}

/// Settings of the access decision queries of `serve`, and `LOKI_TENANT_ID`, which `gateway` reads
/// for its pushes.
#[derive(Debug, Clone, Default, Args)]
pub struct AccessLogQueryArgs {
    /// The base URL of the Loki that stores the audit lane, a plain `http://` URL (required outside
    /// `dev` and `test`; default the compose Loki there).
    #[arg(
        long = "loki-query-url",
        env = "LOKI_QUERY_URL",
        hide_env_values = true
    )]
    pub loki_query_url: Option<String>,
    /// The tenant of the Loki requests, sent as `X-Scope-OrgID` (default `iam`; with
    /// `victorialogs` a number or `number:number`, default `0`).
    #[arg(
        long = "loki-tenant-id",
        env = "LOKI_TENANT_ID",
        hide_env_values = true
    )]
    pub loki_tenant_id: Option<String>,
    /// The kind of the store at the Loki URLs, `loki` or `victorialogs` (default `loki`).
    #[arg(
        long = "access-log-store",
        env = "ACCESS_LOG_STORE",
        hide_env_values = true
    )]
    pub store: Option<String>,
    /// The user name of the store, when something in front of it asks for a Basic login.
    #[arg(
        long = "access-log-query-username",
        env = "ACCESS_LOG_QUERY_USERNAME",
        hide_env_values = true
    )]
    pub query_username: Option<String>,
    /// The password that belongs to the user name.
    #[arg(
        long = "access-log-query-password",
        env = "ACCESS_LOG_QUERY_PASSWORD",
        hide_env_values = true
    )]
    pub query_password: Option<Sensitive<String>>,
    /// The longest time range of one access decision query, a positive duration of at most 7 days
    /// (default `24h`).
    #[arg(
        long = "access-log-query-max-range",
        env = "ACCESS_LOG_QUERY_MAX_RANGE",
        hide_env_values = true
    )]
    pub max_range: Option<String>,
    /// How long the store keeps a decision, a positive duration of at most 400 days (default: not
    /// known, and no query is refused for its age).
    #[arg(
        long = "access-log-hot-retention",
        env = "ACCESS_LOG_HOT_RETENTION",
        hide_env_values = true
    )]
    pub hot_retention: Option<String>,
    /// How long an access decision query may take before it fails with 504, a positive duration of
    /// at most 2 minutes (default `5s`).
    #[arg(
        long = "access-log-query-timeout",
        env = "ACCESS_LOG_QUERY_TIMEOUT",
        hide_env_values = true
    )]
    pub timeout: Option<String>,
    /// The key that seals the cursors of the access decision queries, at least 32 characters
    /// (default a random key per process, so a cursor opens only on the replica that issued it).
    #[arg(
        long = "access-log-cursor-key",
        env = "ACCESS_LOG_CURSOR_KEY",
        hide_env_values = true
    )]
    pub cursor_key: Option<Sensitive<String>>,
}

/// Settings of the declarative route configuration of `serve`.
#[derive(Debug, Clone, Default, Args)]
pub struct RouteConfigurationArgs {
    /// The most routes one route configuration of a host may hold, an integer from 1 to 1000
    /// (default 1000).
    #[arg(
        long = "route-configuration-max-routes",
        env = "ROUTE_CONFIGURATION_MAX_ROUTES",
        hide_env_values = true
    )]
    pub max_routes: Option<String>,
}

/// Settings of the bulk operation runner of `serve`.
#[derive(Debug, Clone, Default, Args)]
pub struct BulkArgs {
    /// The most entities one version of a bulk change may change, an integer from 1 to 1000
    /// (default 1000).
    #[arg(
        long = "bulk-chunk-entities",
        env = "BULK_CHUNK_ENTITIES",
        hide_env_values = true
    )]
    pub chunk_entities: Option<String>,
    /// The most records per second the bulk operation runner commits, an integer of at least 1
    /// (default 2000).
    #[arg(
        long = "bulk-max-records-per-second",
        env = "BULK_MAX_RECORDS_PER_SECOND",
        hide_env_values = true
    )]
    pub max_records_per_second: Option<String>,
}

/// Settings of the anti-entropy task of `serve`.
#[derive(Debug, Clone, Default, Args)]
pub struct AntiEntropyArgs {
    /// How often the anti-entropy task compares the head of the state topic with PostgreSQL, a
    /// positive duration (default 5s).
    #[arg(
        long = "anti-entropy-head-interval",
        env = "ANTI_ENTROPY_HEAD_INTERVAL",
        hide_env_values = true
    )]
    pub head_interval: Option<String>,
    /// How often the anti-entropy task rebuilds the state from the whole topic and compares its
    /// digest with PostgreSQL, a positive duration of at least the head interval (default 10m).
    #[arg(
        long = "anti-entropy-full-interval",
        env = "ANTI_ENTROPY_FULL_INTERVAL",
        hide_env_values = true
    )]
    pub full_interval: Option<String>,
}

/// Settings of the maintenance task of `serve`.
#[derive(Debug, Clone, Default, Args)]
pub struct MaintenanceArgs {
    /// How often the maintenance task runs, a positive duration (default 10m).
    #[arg(
        long = "maintenance-interval",
        env = "MAINTENANCE_INTERVAL",
        hide_env_values = true
    )]
    pub interval: Option<String>,
    /// How long an orphaned grant is kept before the maintenance task purges it, a positive
    /// duration (default 90d).
    #[arg(
        long = "orphaned-grant-retention",
        env = "ORPHANED_GRANT_RETENTION",
        hide_env_values = true
    )]
    pub orphaned_grant_retention: Option<String>,
}

/// Settings of the outbox relay of `serve`.
#[derive(Debug, Clone, Default, Args)]
pub struct RelayArgs {
    /// `postgres://` or `postgresql://` URL of a direct (not pooled) connection that holds the
    /// `LISTEN iam_outbox` of the relay (default `DATABASE_URL`).
    #[arg(
        long = "database-listen-url",
        env = "DATABASE_LISTEN_URL",
        hide_env_values = true
    )]
    pub listen_url: Option<Sensitive<String>>,
    /// The address of the pod, from the downward API; the relay leads only on a database session
    /// that comes from it (required for leadership with `APP_ENV=prod`).
    #[arg(long = "pod-ip", env = "POD_IP", hide_env_values = true)]
    pub pod_ip: Option<String>,
    /// `transaction.timeout.ms` of the transactional relay producer, from 1s to 10s (default
    /// 10s).
    #[arg(
        long = "kafka-transaction-timeout",
        env = "KAFKA_TRANSACTION_TIMEOUT",
        hide_env_values = true
    )]
    pub transaction_timeout: Option<String>,
    /// How long a write waits for the Kafka acknowledgement of its policy version before it
    /// answers `202 Accepted`, from 100ms to 30s (default 5s).
    #[arg(
        long = "publish-wait-timeout",
        env = "PUBLISH_WAIT_TIMEOUT",
        hide_env_values = true
    )]
    pub publish_wait_timeout: Option<String>,
}

/// Settings of `gateway`: the variables it shares with `serve` and its own.
#[derive(Debug, Clone, Default, Args)]
pub struct GatewayArgs {
    /// The variables of `serve`; the gateway reads `APP_ENV`, `LOG_LEVEL`, `SHUTDOWN_GRACE_PERIOD`
    /// and the token settings of them, and ignores the rest.
    #[command(flatten)]
    pub service: ServeArgs,
    /// Address of the public listener (default `0.0.0.0:8443`).
    #[arg(
        long = "gateway-listen",
        env = "GATEWAY_LISTEN",
        hide_env_values = true
    )]
    pub listen: Option<String>,
    /// Address of the internal listener for `iam-control` and the gateway pods (default
    /// `0.0.0.0:9090`).
    #[arg(
        long = "gateway-internal-listen",
        env = "GATEWAY_INTERNAL_LISTEN",
        hide_env_values = true
    )]
    pub internal_listen: Option<String>,
    /// Address of the probe listener (default `0.0.0.0:9092`).
    #[arg(
        long = "gateway-probe-listen",
        env = "GATEWAY_PROBE_LISTEN",
        hide_env_values = true
    )]
    pub probe_listen: Option<String>,
    /// Address of the decision listener for the microservices that call the decision API (default
    /// `0.0.0.0:9091`).
    #[arg(
        long = "gateway-decision-listen",
        env = "GATEWAY_DECISION_LISTEN",
        hide_env_values = true
    )]
    pub decision_listen: Option<String>,
    /// PEM file of the certificate chain of the public listener, hot-reloaded; required with
    /// `GATEWAY_TLS_KEY_FILE`, and outside `APP_ENV` `dev` and `test` unless `GATEWAY_PLAIN_HTTP`
    /// is true.
    #[arg(
        long = "gateway-tls-cert-file",
        env = "GATEWAY_TLS_CERT_FILE",
        hide_env_values = true
    )]
    pub tls_cert_file: Option<String>,
    /// PEM file of the private key of the public listener, hot-reloaded; required with
    /// `GATEWAY_TLS_CERT_FILE`, and outside `APP_ENV` `dev` and `test` unless `GATEWAY_PLAIN_HTTP`
    /// is true.
    #[arg(
        long = "gateway-tls-key-file",
        env = "GATEWAY_TLS_KEY_FILE",
        hide_env_values = true
    )]
    pub tls_key_file: Option<String>,
    /// Whether the proxy listeners serve plain HTTP in every `APP_ENV`, for a gateway behind an edge
    /// that ends TLS (default `false`); refused together with a certificate pair.
    #[arg(
        long = "gateway-plain-http",
        env = "GATEWAY_PLAIN_HTTP",
        hide_env_values = true
    )]
    pub plain_http: Option<String>,
    /// Name of the pod, from the Kubernetes downward API.
    #[arg(long = "pod-name", env = "POD_NAME", hide_env_values = true)]
    pub pod_name: Option<String>,
    /// Namespace of the pod, from the Kubernetes downward API.
    #[arg(long = "pod-namespace", env = "POD_NAMESPACE", hide_env_values = true)]
    pub pod_namespace: Option<String>,
    /// How the gateway discovers upstream endpoints: `kubernetes` (default) or `static`.
    #[arg(
        long = "upstream-discovery",
        env = "UPSTREAM_DISCOVERY",
        hide_env_values = true
    )]
    pub upstream_discovery: Option<String>,
    /// JSON file of the upstream endpoints; required with `UPSTREAM_DISCOVERY=static`.
    #[arg(
        long = "upstream-static-endpoints-file",
        env = "UPSTREAM_STATIC_ENDPOINTS_FILE",
        hide_env_values = true
    )]
    pub upstream_static_endpoints_file: Option<String>,
    /// Whether every connection of the public listener starts with a Proxy Protocol v2 header,
    /// which names the client address (default `false`).
    #[arg(
        long = "gateway-proxy-protocol",
        env = "GATEWAY_PROXY_PROTOCOL",
        hide_env_values = true
    )]
    pub gateway_proxy_protocol: Option<String>,
    /// The header in which a peer of `GATEWAY_PROXY_TRUSTED_CIDRS` names the client address of a
    /// request (default none: the address is the one of the connection).
    #[arg(
        long = "gateway-client-address-header",
        env = "GATEWAY_CLIENT_ADDRESS_HEADER",
        hide_env_values = true
    )]
    pub gateway_client_address_header: Option<String>,
    /// The comma-separated networks whose peers may name a client address, in the header or in a
    /// Proxy Protocol header (default none).
    #[arg(
        long = "gateway-proxy-trusted-cidrs",
        env = "GATEWAY_PROXY_TRUSTED_CIDRS",
        hide_env_values = true
    )]
    pub gateway_proxy_trusted_cidrs: Option<String>,
    /// The comma-separated hosts on which the public listener serves the merged `OpenAPI`
    /// document itself (default none).
    #[arg(
        long = "gateway-docs-hosts",
        env = "GATEWAY_DOCS_HOSTS",
        hide_env_values = true
    )]
    pub gateway_docs_hosts: Option<String>,
    /// The file the gateway writes the supergraph of its snapshot to, for its router sidecar
    /// (default none: no file is written).
    #[arg(
        long = "gateway-supergraph-file",
        env = "GATEWAY_SUPERGRAPH_FILE",
        hide_env_values = true
    )]
    pub gateway_supergraph_file: Option<String>,
    /// The JSON file with the SHA-256 digests of the accepted test tokens and the accounts of the
    /// synthetic tenants (default none: a request with a test token is answered 403).
    #[arg(
        long = "gateway-test-traffic-file",
        env = "GATEWAY_TEST_TRAFFIC_FILE",
        hide_env_values = true
    )]
    pub gateway_test_traffic_file: Option<String>,
    /// The loopback URL of the federation router sidecar that the requests of federated routes
    /// are forwarded to, `http://127.0.0.1:<port>` (default none: federated routes have no
    /// endpoint and answer 502).
    #[arg(
        long = "gateway-router-url",
        env = "GATEWAY_ROUTER_URL",
        hide_env_values = true
    )]
    pub gateway_router_url: Option<String>,
    /// The path of the readiness endpoint of the router sidecar, which startup and readiness also
    /// require to answer 2xx when `GATEWAY_ROUTER_URL` is set (default `/readiness`).
    #[arg(
        long = "gateway-router-ready-path",
        env = "GATEWAY_ROUTER_READY_PATH",
        hide_env_values = true
    )]
    pub gateway_router_ready_path: Option<String>,
    /// The most idle connections per host that the pool of the router hop keeps, from 1 to 1024
    /// (default 32).
    #[arg(
        long = "gateway-router-pool-idle",
        env = "GATEWAY_ROUTER_POOL_IDLE",
        hide_env_values = true
    )]
    pub gateway_router_pool_idle: Option<String>,
    /// The protocol of the router hop, `http1` (default) or `h2c`.
    #[arg(
        long = "gateway-router-protocol",
        env = "GATEWAY_ROUTER_PROTOCOL",
        hide_env_values = true
    )]
    pub gateway_router_protocol: Option<String>,
    /// The most authorization plans of federated operations the gateway keeps, from 1 to 1000000
    /// (default 10000).
    #[arg(
        long = "gateway-federated-plan-cache-capacity",
        env = "GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY",
        hide_env_values = true
    )]
    pub gateway_federated_plan_cache_capacity: Option<String>,
    /// The smallest response of a federated route, in bytes, that the gateway compresses with
    /// zstd, br or gzip for a client that accepts one, from 1 to 16777216 (default 1024).
    #[arg(
        long = "gateway-compression-min-bytes",
        env = "GATEWAY_COMPRESSION_MIN_BYTES",
        hide_env_values = true
    )]
    pub gateway_compression_min_bytes: Option<String>,
    /// Whether an operation that one subgraph answers alone goes straight to the upstream that
    /// subgraph is bound to instead of the router (default `true`).
    #[arg(
        long = "gateway-federation-bypass",
        env = "GATEWAY_FEDERATION_BYPASS",
        hide_env_values = true
    )]
    pub gateway_federation_bypass: Option<String>,
    /// Whether requests prefer the endpoints of the gateway's own zone (default `true`).
    #[arg(
        long = "upstream-zone-aware",
        env = "UPSTREAM_ZONE_AWARE",
        hide_env_values = true
    )]
    pub upstream_zone_aware: Option<String>,
    /// The zone of this gateway pod; unset, it is taken from the pod's entry in the
    /// `iam-gateway-peers` `EndpointSlices`.
    #[arg(long = "gateway-zone", env = "GATEWAY_ZONE", hide_env_values = true)]
    pub gateway_zone: Option<String>,
    /// SASL user name of the bootstrap principal `iam-gateway-bootstrap` (required with
    /// `SASL_SSL`).
    #[arg(
        long = "kafka-bootstrap-sasl-username",
        env = "KAFKA_BOOTSTRAP_SASL_USERNAME",
        hide_env_values = true
    )]
    pub kafka_bootstrap_sasl_username: Option<String>,
    /// SASL password of the bootstrap principal (required with `SASL_SSL`).
    #[arg(
        long = "kafka-bootstrap-sasl-password",
        env = "KAFKA_BOOTSTRAP_SASL_PASSWORD",
        hide_env_values = true
    )]
    pub kafka_bootstrap_sasl_password: Option<Sensitive<String>>,
    /// How long one fetch of the state tail waits for records (default `100ms`, positive).
    #[arg(
        long = "kafka-fetch-max-wait",
        env = "KAFKA_FETCH_MAX_WAIT",
        hide_env_values = true
    )]
    pub kafka_fetch_max_wait: Option<String>,
    /// The longest gap in the proof of freshness before the pod is not ready, and the longest
    /// random delay of a rebootstrap (default `2s`, positive).
    #[arg(
        long = "freshness-ready-bound",
        env = "FRESHNESS_READY_BOUND",
        hide_env_values = true
    )]
    pub freshness_ready_bound: Option<String>,
    /// The longest a snapshot may be served without a proof of freshness (default `15s`, from
    /// `3s` to `30s` and above `FRESHNESS_READY_BOUND`).
    #[arg(
        long = "freshness-hard-bound",
        env = "FRESHNESS_HARD_BOUND",
        hide_env_values = true
    )]
    pub freshness_hard_bound: Option<String>,
    /// How often the pod probes the state topic for a proof of freshness (default `500ms`,
    /// positive).
    #[arg(
        long = "freshness-probe-interval",
        env = "FRESHNESS_PROBE_INTERVAL",
        hide_env_values = true
    )]
    pub freshness_probe_interval: Option<String>,
    /// How often the apply thread checks a sixteenth of the shards against the raw records
    /// (default `1s`, positive).
    #[arg(
        long = "derived-state-check-interval",
        env = "DERIVED_STATE_CHECK_INTERVAL",
        hide_env_values = true
    )]
    pub derived_state_check_interval: Option<String>,
    /// The longest a request waits for a snapshot of the policy version it names, with
    /// `X-IAM-Min-Policy-Version` or the `__Host-iam_pv` cookie (default `1s`, positive).
    #[arg(long = "ryw-max-wait", env = "RYW_MAX_WAIT", hide_env_values = true)]
    pub ryw_max_wait: Option<String>,
    /// How long `service drain` waits for the endpoint removal and the load balancer
    /// deregistration to propagate (default `45s`, positive).
    #[arg(
        long = "drain-propagation-delay",
        env = "DRAIN_PROPAGATION_DELAY",
        hide_env_values = true
    )]
    pub drain_propagation_delay: Option<String>,
    /// How long a WebSocket or SSE stream may carry no traffic before the gateway closes it
    /// (default `5m`, positive).
    #[arg(
        long = "stream-idle-timeout",
        env = "STREAM_IDLE_TIMEOUT",
        hide_env_values = true
    )]
    pub stream_idle_timeout: Option<String>,
    /// The longest a WebSocket or SSE stream lives, whatever its token says (default `1h`,
    /// positive).
    #[arg(
        long = "stream-max-lifetime",
        env = "STREAM_MAX_LIFETIME",
        hide_env_values = true
    )]
    pub stream_max_lifetime: Option<String>,
    /// How many operations one GraphQL subscription socket holds open (default `100`, from `1` to
    /// `10000`).
    #[arg(
        long = "graphql-ws-max-subscriptions",
        env = "GRAPHQL_WS_MAX_SUBSCRIPTIONS",
        hide_env_values = true
    )]
    pub graphql_ws_max_subscriptions: Option<String>,
    /// How long a client of a GraphQL subscription socket may take to send `connection_init`
    /// (default `5s`, positive).
    #[arg(
        long = "graphql-ws-init-timeout",
        env = "GRAPHQL_WS_INIT_TIMEOUT",
        hide_env_values = true
    )]
    pub graphql_ws_init_timeout: Option<String>,
    /// How many polls of `/internal/policy/applied` may wait at once; a further poll gets 503
    /// (default `256`, from `1` to `100000`).
    #[arg(
        long = "applied-poll-max-concurrent",
        env = "APPLIED_POLL_MAX_CONCURRENT",
        hide_env_values = true
    )]
    pub applied_poll_max_concurrent: Option<String>,
    /// The cache misses of GraphQL documents one subject may cause per second (default `20`, from
    /// `1` to `100000`).
    #[arg(
        long = "graphql-parse-misses-per-second",
        env = "GRAPHQL_PARSE_MISSES_PER_SECOND",
        hide_env_values = true
    )]
    pub graphql_parse_misses_per_second: Option<String>,
    /// The bytes of GraphQL document text one subject may have parsed per second (default
    /// `1048576`, from `1024` to `1073741824`).
    #[arg(
        long = "graphql-parse-bytes-per-second",
        env = "GRAPHQL_PARSE_BYTES_PER_SECOND",
        hide_env_values = true
    )]
    pub graphql_parse_bytes_per_second: Option<String>,
    /// How many ready pods of a zone never go unready for staleness (default `1`, from `1` to
    /// `8`).
    #[arg(
        long = "readiness-az-floor",
        env = "READINESS_AZ_FLOOR",
        hide_env_values = true
    )]
    pub readiness_az_floor: Option<String>,
    /// `redis://` or `rediss://` (TLS) URL of the Valkey that holds the shared rate counters, or
    /// `redis+sentinel://host[:port],host[:port]/service` (`rediss+sentinel://` for TLS) for a
    /// Sentinel group (default `redis://localhost:6379`).
    #[arg(
        long = "rate-limit-store-url",
        env = "RATE_LIMIT_STORE_URL",
        hide_env_values = true
    )]
    pub rate_limit_store_url: Option<Sensitive<String>>,
    /// PEM file of the CA certificates that anchor the TLS of the shared rate counters, only with
    /// a `rediss://` or `rediss+sentinel://` URL (default: the certificate store of the host).
    #[arg(
        long = "rate-limit-store-ca-file",
        env = "RATE_LIMIT_STORE_CA_FILE",
        hide_env_values = true
    )]
    pub rate_limit_store_ca_file: Option<String>,
    /// The longest one call of the shared rate counters may take, 1ms to 50ms (default `10ms`).
    #[arg(
        long = "rate-limit-store-timeout",
        env = "RATE_LIMIT_STORE_TIMEOUT",
        hide_env_values = true
    )]
    pub rate_limit_store_timeout: Option<String>,
    /// How long the breaker of the shared rate counters stays open before one probe call, 1s to 5m
    /// (default `5s`).
    #[arg(
        long = "rate-limit-breaker-open-duration",
        env = "RATE_LIMIT_BREAKER_OPEN_DURATION",
        hide_env_values = true
    )]
    pub rate_limit_breaker_open_duration: Option<String>,
    /// The requests per period that one client address may make before the local flood guard
    /// answers 429, 1 to 10000000 (default `2000`).
    #[arg(
        long = "rate-limit-guard-limit",
        env = "RATE_LIMIT_GUARD_LIMIT",
        hide_env_values = true
    )]
    pub rate_limit_guard_limit: Option<String>,
    /// The period of `RATE_LIMIT_GUARD_LIMIT`, 100ms to 1m (default `1s`).
    #[arg(
        long = "rate-limit-guard-period",
        env = "RATE_LIMIT_GUARD_PERIOD",
        hide_env_values = true
    )]
    pub rate_limit_guard_period: Option<String>,
    /// The requests that one client address may make at once before the local flood guard answers
    /// 429, 1 to 10000000 (default `2000`).
    #[arg(
        long = "rate-limit-guard-burst",
        env = "RATE_LIMIT_GUARD_BURST",
        hide_env_values = true
    )]
    pub rate_limit_guard_burst: Option<String>,
    /// The share of allowed requests that is written to the access log, a decimal number from 0
    /// to 1 (default `0.01`).
    #[arg(
        long = "log-allow-sample-rate",
        env = "LOG_ALLOW_SAMPLE_RATE",
        hide_env_values = true
    )]
    pub log_allow_sample_rate: Option<String>,
    /// The records per second and pod that the `error` and `audit` classes of the access log may
    /// write, as `error=<n>,audit=<n>` (default `error=1000,audit=2000`).
    #[arg(
        long = "log-class-budgets",
        env = "LOG_CLASS_BUDGETS",
        hide_env_values = true
    )]
    pub log_class_budgets: Option<String>,
    /// The capacity of the channel from the request path to the access log writer, from 1 to
    /// 16777216 (default `65536`).
    #[arg(
        long = "log-channel-capacity",
        env = "LOG_CHANNEL_CAPACITY",
        hide_env_values = true
    )]
    pub log_channel_capacity: Option<String>,
    /// The push endpoint of Loki for the audit lane of the access log, a plain `http://` URL
    /// (required outside `dev` and `test`; default the compose Loki there; must be unset with the
    /// store `victorialogs`).
    #[arg(long = "loki-push-url", env = "LOKI_PUSH_URL", hide_env_values = true)]
    pub loki_push_url: Option<String>,
    /// How often the audit lane is pushed to Loki (default `1s`).
    #[arg(
        long = "access-log-audit-flush-interval",
        env = "ACCESS_LOG_AUDIT_FLUSH_INTERVAL",
        hide_env_values = true
    )]
    pub access_log_audit_flush_interval: Option<String>,
    /// How long the oldest audit record may wait for Loki's acknowledgement before audit-required
    /// requests are refused with 503 `audit_unavailable` (default `5s`).
    #[arg(
        long = "access-log-audit-max-pending",
        env = "ACCESS_LOG_AUDIT_MAX_PENDING",
        hide_env_values = true
    )]
    pub access_log_audit_max_pending: Option<String>,
}

/// Arguments of `check-config`: the run mode and the settings of both modes.
#[derive(Debug, Clone, Default, Args)]
pub struct CheckConfigArgs {
    /// The run mode to validate: `control` (default) or `gateway`.
    #[arg(long, value_enum, default_value_t = Mode::Control)]
    pub mode: Mode,
    /// The settings of both modes.
    #[command(flatten)]
    pub gateway: GatewayArgs,
}

/// Settings of the control-plane Kafka connection and of the topics it works on.
#[derive(Debug, Clone, Default, Args)]
pub struct KafkaArgs {
    /// Comma-separated `host:port` pairs of the Kafka bootstrap servers (required).
    #[arg(
        long = "kafka-bootstrap-servers",
        env = "KAFKA_BOOTSTRAP_SERVERS",
        hide_env_values = true
    )]
    pub bootstrap_servers: Option<String>,
    /// `SASL_SSL` or `PLAINTEXT`; `PLAINTEXT` only when `APP_ENV` is `dev` or `test` (default
    /// `SASL_SSL`).
    #[arg(
        long = "kafka-security-protocol",
        env = "KAFKA_SECURITY_PROTOCOL",
        hide_env_values = true
    )]
    pub security_protocol: Option<String>,
    /// `SCRAM-SHA-512` or `SCRAM-SHA-256` (default `SCRAM-SHA-512`).
    #[arg(
        long = "kafka-sasl-mechanism",
        env = "KAFKA_SASL_MECHANISM",
        hide_env_values = true
    )]
    pub sasl_mechanism: Option<String>,
    /// SASL user name (required with `SASL_SSL`).
    #[arg(
        long = "kafka-sasl-username",
        env = "KAFKA_SASL_USERNAME",
        hide_env_values = true
    )]
    pub sasl_username: Option<String>,
    /// SASL password (required with `SASL_SSL`).
    #[arg(
        long = "kafka-sasl-password",
        env = "KAFKA_SASL_PASSWORD",
        hide_env_values = true
    )]
    pub sasl_password: Option<Sensitive<String>>,
    /// SASL user name of the negative probe's principal, which holds no ACL (optional, set
    /// together with the password).
    #[arg(
        long = "kafka-probe-sasl-username",
        env = "KAFKA_PROBE_SASL_USERNAME",
        hide_env_values = true
    )]
    pub probe_sasl_username: Option<String>,
    /// SASL password of the negative probe's principal (optional, set together with the user
    /// name).
    #[arg(
        long = "kafka-probe-sasl-password",
        env = "KAFKA_PROBE_SASL_PASSWORD",
        hide_env_values = true
    )]
    pub probe_sasl_password: Option<Sensitive<String>>,
    /// PEM file of the certificate authority to trust instead of the system roots.
    #[arg(long = "kafka-ca-file", env = "KAFKA_CA_FILE", hide_env_values = true)]
    pub ca_file: Option<String>,
    /// Client id of the connection (default `iam-control`).
    #[arg(
        long = "kafka-client-id",
        env = "KAFKA_CLIENT_ID",
        hide_env_values = true
    )]
    pub client_id: Option<String>,
    /// Timeout of opening a Kafka connection (default 1s).
    #[arg(
        long = "kafka-connect-timeout",
        env = "KAFKA_CONNECT_TIMEOUT",
        hide_env_values = true
    )]
    pub connect_timeout: Option<String>,
    /// Timeout of one Kafka request, at least `KAFKA_CONNECT_TIMEOUT` (default 2s).
    #[arg(
        long = "kafka-request-timeout",
        env = "KAFKA_REQUEST_TIMEOUT",
        hide_env_values = true
    )]
    pub request_timeout: Option<String>,
    /// Pause between two attempts of a retried Kafka request (default 20ms).
    #[arg(
        long = "kafka-retry-delay",
        env = "KAFKA_RETRY_DELAY",
        hide_env_values = true
    )]
    pub retry_delay: Option<String>,
    /// `enforce`, `single-broker` (replication factor 1, every other rule kept) or `relaxed`;
    /// `relaxed` only when `APP_ENV` is `dev` or `test` (default `enforce`).
    #[arg(
        long = "kafka-config-gates",
        env = "KAFKA_CONFIG_GATES",
        hide_env_values = true
    )]
    pub config_gates: Option<String>,
    /// The state topic of the IAM policy log (default `iam.policy.state.v1`).
    #[arg(long = "policy-topic", env = "POLICY_TOPIC", hide_env_values = true)]
    pub policy_topic: Option<String>,
    /// The topic of the IAM events (default `iam.events.v1`).
    #[arg(long = "events-topic", env = "EVENTS_TOPIC", hide_env_values = true)]
    pub events_topic: Option<String>,
}

/// Settings of the offline validation of User service access tokens.
#[derive(Debug, Clone, Default, Args)]
pub struct TokenArgs {
    /// File of 1 to 3 PEM RSA public keys, newest last, reloaded when it changes (required).
    #[arg(
        long = "jwt-public-keys-file",
        env = "JWT_PUBLIC_KEYS_FILE",
        hide_env_values = true
    )]
    pub public_keys_file: Option<String>,
    /// Required `iss` of every token (default `vilnacrm-user-service`).
    #[arg(long = "jwt-issuer", env = "JWT_ISSUER", hide_env_values = true)]
    pub issuer: Option<String>,
    /// Audience every token's `aud` must contain (default `vilnacrm-api`).
    #[arg(long = "jwt-audience", env = "JWT_AUDIENCE", hide_env_values = true)]
    pub audience: Option<String>,
    /// Tolerated clock difference to the token issuer, at most 60s (default 30s).
    #[arg(
        long = "jwt-clock-skew",
        env = "JWT_CLOCK_SKEW",
        hide_env_values = true
    )]
    pub clock_skew: Option<String>,
    /// Longest accepted `exp - iat` of a token (default 900s).
    #[arg(
        long = "max-token-lifetime",
        env = "MAX_TOKEN_LIFETIME",
        hide_env_values = true
    )]
    pub max_token_lifetime: Option<String>,
    /// Largest number of memoized token identities, at least 1000 (default 200000).
    #[arg(
        long = "token-memo-capacity",
        env = "TOKEN_MEMO_CAPACITY",
        hide_env_values = true
    )]
    pub memo_capacity: Option<String>,
    /// Longest time a token identity is memoized, at most `MAX_TOKEN_LIFETIME` (default 900s).
    #[arg(
        long = "token-memo-max-ttl",
        env = "TOKEN_MEMO_MAX_TTL",
        hide_env_values = true
    )]
    pub memo_max_ttl: Option<String>,
    /// Audience a service caller's token must contain to call IAM (default `vilnacrm-iam`).
    #[arg(
        long = "jwt-caller-audience",
        env = "JWT_CALLER_AUDIENCE",
        hide_env_values = true
    )]
    pub caller_audience: Option<String>,
    /// Longest accepted `exp - iat` of a service caller's token, at most 3600s and at most
    /// `MAX_TOKEN_LIFETIME` (default 900s).
    #[arg(
        long = "jwt-service-token-max-lifetime",
        env = "JWT_SERVICE_TOKEN_MAX_LIFETIME",
        hide_env_values = true
    )]
    pub service_token_max_lifetime: Option<String>,
}

/// Settings of the `ServiceAccount` tokens the management API accepts (Story 16.7).
#[derive(Debug, Clone, Default, Args)]
pub struct ServiceAccountArgs {
    /// Audience a `ServiceAccount` token must be issued for, such as `iam-control`; set together
    /// with the allow-list (default: none, no such token is accepted).
    #[arg(
        id = "service_account_audience",
        long = "service-account-audience",
        env = "SERVICE_ACCOUNT_AUDIENCE",
        hide_env_values = true
    )]
    pub audience: Option<String>,
    /// The accepted accounts, comma-separated `name=system:serviceaccount:namespace:account`
    /// entries, where `name` is the service principal the account acts as (default: none).
    #[arg(
        id = "service_account_allowlist",
        long = "service-account-allowlist",
        env = "SERVICE_ACCOUNT_ALLOWLIST",
        hide_env_values = true
    )]
    pub allowlist: Option<String>,
    /// The reviewed routes of the accounts, a JSON object with one entry per service principal:
    /// `hosts`, `pathPrefixes`, `anonymous`, `origins` and `upstream` (default: none, so no accepted account
    /// may write a route).
    #[arg(
        id = "service_account_routes",
        long = "service-account-routes",
        env = "SERVICE_ACCOUNT_ROUTES",
        hide_env_values = true
    )]
    pub routes: Option<String>,
}

/// Settings of `migrate` and `migrate revert`.
#[derive(Debug, Clone, Default, Args)]
pub struct MigrateArgs {
    /// The settings that come from Secrets.
    #[command(flatten)]
    pub secrets: SecretArgs,
    /// Settings of the PostgreSQL pool.
    #[command(flatten)]
    pub database: DatabaseArgs,
    /// How long to wait for the database, one attempt per second (default 30s).
    #[arg(
        long = "wait-timeout",
        env = "DATABASE_WAIT_TIMEOUT",
        hide_env_values = true
    )]
    pub wait_timeout: Option<String>,
    /// The database role of `serve`: after the migrations it gets its rights on the tables (default: no
    /// right is changed).
    #[arg(
        long = "runtime-role",
        env = "DATABASE_RUNTIME_ROLE",
        hide_env_values = true
    )]
    pub runtime_role: Option<String>,
    /// Revert instead of apply.
    #[command(subcommand)]
    pub action: Option<MigrateAction>,
}

/// Settings of `iam-bootstrap`: the settings of `serve` and who becomes the first administrator.
#[derive(Debug, Clone, Default, Args)]
pub struct IamBootstrapArgs {
    /// Settings of the service: the bootstrap connects as `serve` does.
    #[command(flatten)]
    pub service: ServeArgs,
    /// How long to wait for a database that cannot be reached yet, one attempt per second
    /// (default 30s).
    #[arg(
        long = "wait-timeout",
        env = "DATABASE_WAIT_TIMEOUT",
        hide_env_values = true
    )]
    pub wait_timeout: Option<String>,
    /// UUID of the user who becomes the first administrator; exactly one of `--admin-user`,
    /// `--admin-service` and `--without-admin` is required.
    #[arg(long = "admin-user")]
    pub admin_user: Option<String>,
    /// Service name of the service principal that becomes the first administrator; exactly one of
    /// `--admin-user`, `--admin-service` and `--without-admin` is required.
    #[arg(long = "admin-service")]
    pub admin_service: Option<String>,
    /// Creates no administrator and changes none, for an environment without a user yet; the rest
    /// of the bootstrap runs, and a later run names the administrator.
    #[arg(long = "without-admin")]
    pub without_admin: bool,
    /// Host of IAM's management routes: the bootstrap also seeds the upstream `iam-control` and
    /// the routes of IAM's management API on it; without the option the seed is skipped.
    #[arg(long = "iam-host")]
    pub iam_host: Option<String>,
    /// Restores the seeded upstream and routes of `--iam-host` instead of creating an
    /// administrator; `--iam-host` is required and the subject options are not accepted.
    #[arg(long = "repair-routes")]
    pub repair_routes: bool,
    /// A service principal to seed, `name=system:serviceaccount:namespace:account`; repeatable.
    /// It gets the role `route-registrar` unless `--role` names another one.
    #[arg(long = "principal")]
    pub principals: Vec<String>,
    /// The role of a principal, `name=role` with `route-registrar` or `policy-drill`; repeatable.
    #[arg(long = "role")]
    pub roles: Vec<String>,
}

/// Arguments of `openapi-export` and `graphql-export`.
#[derive(Debug, Clone, Args)]
pub struct ExportArgs {
    /// File to write; standard output when absent.
    #[arg(long)]
    pub output: Option<PathBuf>,
}

/// Arguments of `healthcheck`.
#[derive(Debug, Clone, Args)]
pub struct HealthcheckArgs {
    /// The run mode to probe: `control` (default) probes `/ping` on the service port, `gateway`
    /// probes `/ping` on the probe listener.
    #[arg(long, value_enum, default_value_t = Mode::Control)]
    pub mode: Mode,
    /// With `--mode gateway`, the probe to request: `live` requests `/ping` (the default), `ready`
    /// requests `/internal/ready`, which follows the readiness of the pod, its router sidecar
    /// included (Story 5.7 of issue #27).
    #[arg(long, value_enum, default_value_t = Probe::Live)]
    pub probe: Probe,
    /// Address of the probe listener of the gateway (default `0.0.0.0:9092`).
    #[arg(
        long = "gateway-probe-listen",
        env = "GATEWAY_PROBE_LISTEN",
        hide_env_values = true
    )]
    pub probe_listen: Option<String>,
    /// TCP port of the service (default 8081).
    #[arg(long = "port", env = "APP_PORT", hide_env_values = true)]
    pub port: Option<String>,
    /// IP address the service listens on; the loopback interface is probed when it is an
    /// unspecified address such as `0.0.0.0` (default `127.0.0.1`).
    #[arg(long = "host", env = "APP_HOST", hide_env_values = true)]
    pub host: Option<String>,
}

/// Arguments of `drain`.
#[derive(Debug, Clone, Default, Args)]
pub struct DrainArgs {
    /// Address of the probe listener of the gateway (default `0.0.0.0:9092`); an unspecified host
    /// is replaced by the loopback address.
    #[arg(
        long = "gateway-probe-listen",
        env = "GATEWAY_PROBE_LISTEN",
        hide_env_values = true
    )]
    pub probe_listen: Option<String>,
    /// How long the gateway waits before it answers (default `45s`, positive); the call waits for
    /// the answer a little longer.
    #[arg(
        long = "drain-propagation-delay",
        env = "DRAIN_PROPAGATION_DELAY",
        hide_env_values = true
    )]
    pub drain_propagation_delay: Option<String>,
}

/// Arguments of `route-register`; every one is required.
#[derive(Debug, Clone, Default, Args)]
pub struct RouteRegisterArgs {
    /// The service whose routes are registered, such as `user-service`.
    #[arg(long = "route-service", env = "ROUTE_SERVICE", hide_env_values = true)]
    pub service: Option<String>,
    /// The JSON file with the public host and the routes of the service.
    #[arg(long = "route-file", env = "ROUTE_FILE", hide_env_values = true)]
    pub file: Option<String>,
    /// The `http://` address of the management API, such as `http://iam-control.api-gateway.svc:8081`.
    #[arg(
        long = "route-gateway-url",
        env = "ROUTE_GATEWAY_URL",
        hide_env_values = true
    )]
    pub gateway_url: Option<String>,
    /// The file with the bearer token, read again for every request.
    #[arg(
        long = "route-token-file",
        env = "ROUTE_TOKEN_FILE",
        hide_env_values = true
    )]
    pub token_file: Option<String>,
}

#[cfg(test)]
mod tests;
