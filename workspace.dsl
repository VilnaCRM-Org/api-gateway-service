workspace "IAM API gateway architecture" "C4 model of the IAM API gateway: system context, containers and components." {
    !identifiers hierarchical
    model {
        properties {
            "structurizr.groupSeparator" "/"
        }
        customer = person "Customer" "The subject of authorization: a person whose User service token the gateway verifies on every request."
        administrator = person "Administrator" "Manages roles, assignments, specifications, permissions, upstreams, routes, rate policies and revocations, and reads the logs, through the CRM frontend."
        userService = softwareSystem "User service" "Issues the RS256 tokens that IAM verifies and publishes session and user events to user.events.v1; IAM never calls it." {
            tags "External"
        }
        notificationService = softwareSystem "Notification service" "Tails iam.events.v1 and selects events by type." {
            tags "External"
        }
        upstreamServices = softwareSystem "Upstream services" "Core, Payment, Analytics, Webhook, Integration, IP telephony: receive authorized requests with principal headers." {
            tags "External"
        }
        deliveryPlatform = softwareSystem "Cluster platform" "Argo CD deploys the chart of the gateway." {
            tags "External"
        }
        system = softwareSystem "IAM API gateway" "VilnaCRM's API gateway and authorization service: authenticates, authorizes and proxies REST, GraphQL and streaming traffic; manages roles, permissions and routes; keeps security and access logs." {
            edge = container "Edge" "Shared entry of the cluster: Cloudflare ends the TLS of the client and sends the request through a tunnel, Traefik routes the host to the gateway. It decides nothing about access." "Cloudflare tunnel, Traefik" {
                tags "External"
            }
            gateway = container "iam-gateway" "Data plane: serves plain HTTP behind the edge, verifies tokens offline, authorizes from the in-process policy snapshot, rate-limits, proxies REST, GraphQL and streams, and logs decisions. Runs as service gateway from the image that also runs the control plane; it opens no PostgreSQL pool." "Rust, hyper, tokio"
            federationRouter = container "federation-router" "Sidecar of each gateway pod (ADR 0034): Hive Router listening on the loopback of the pod, reachable only by its gateway; plans every federated GraphQL operation that the gateway has authorized into subgraph fetches and joins their answers, from the supergraph that its gateway applied and wrote to the shared volume." "Hive Router, Rust" {
                tags "Sidecar"
            }
            database = container "PostgreSQL 16" "Run by CloudNativePG in the clusters. Stores roles, assignments, the permission catalogue, specifications, upstreams, routes, rate policies, revocations, the outbox and the security audit log." "PostgreSQL 16" {
                tags "Database"
            }
            kafka = container "Kafka on Strimzi" "Carries iam.policy.state.v1, iam.events.v1 and user.events.v1." "Apache Kafka, Strimzi"
            valkey = container "Valkey" "Rate-limit counters; never on the authorization path." "Valkey" {
                tags "Database"
            }
            accessLog = container "Access log store" "Access-decision log. In the clusters VictoriaLogs, which the log collector of the platform fills from the output of the gateway; in the development stack Loki, to which the gateway pushes the audit lane." "VictoriaLogs, Loki"
            kubernetesApi = container "Kubernetes API" "EndpointSlices for upstream discovery and the pod list for Sync-Fence." "Kubernetes" {
                tags "External"
            }
            control = container "iam-control" "Control plane: owns PostgreSQL; serves the management API and the decision API; publishes policy state and events; consumes User service events; coordinates Sync-Fence; also runs migrations and exports the API contracts. The component view shows the crates that both run modes are built from." "Rust, axum, tokio" {
                compositionRoot = component "service" "Composition root: CLI, configuration, wiring, router, middleware, OpenAPI document, GraphQL schema." "Rust crate"
                group "Shared" {
                    group "Shared/Domain" {
                        sharedDomain = component "shared-domain" "Aggregate root, domain event, bus ports, technical ports, UUID and page value objects." "Rust crate" {
                            tags "Domain"
                        }
                    }
                    group "Shared/Application" {
                        sharedApplication = component "shared-application" "Problem document, problem-aware extractors, fallbacks, request timeout, GraphQL error helpers." "Rust crate" {
                            tags "Application"
                        }
                    }
                    group "Shared/Logging" {
                        sharedLogging = component "shared-logging" "Log format, scrubber, failure entry, panic hook and the wrapper of a credential." "Rust crate" {
                            tags "Infrastructure"
                        }
                    }
                    group "Shared/Infrastructure" {
                        sharedInfrastructure = component "shared-infrastructure" "In-process buses, cache adapter, clock, UUID generator, connection pool, migrator." "Rust crate" {
                            tags "Infrastructure"
                        }
                    }
                }
                group "Internal/HealthCheck" {
                    group "Internal/HealthCheck/Domain" {
                        healthCheckDomain = component "health-check-domain" "HealthProbe port, Dependency and HealthReport value objects." "Rust crate" {
                            tags "Domain"
                        }
                    }
                    group "Internal/HealthCheck/Application" {
                        healthCheckApplication = component "health-check-application" "HealthService and the GET /api/health handler." "Rust crate" {
                            tags "Application"
                        }
                    }
                    group "Internal/HealthCheck/Infrastructure" {
                        healthCheckInfrastructure = component "health-check-infrastructure" "PostgreSQL and cache probes." "Rust crate" {
                            tags "Infrastructure"
                        }
                    }
                }
                group "CompanySubdomain/SomeModule" {
                    group "CompanySubdomain/SomeModule/Domain" {
                        someModuleDomain = component "some-module-domain" "ExampleApiResource aggregate, value objects, created event, repository port." "Rust crate" {
                            tags "Domain"
                        }
                    }
                    group "CompanySubdomain/SomeModule/Application" {
                        someModuleApplication = component "some-module-application" "Create command, get and list queries, audit subscriber, REST handlers, GraphQL resolvers." "Rust crate" {
                            tags "Application"
                        }
                    }
                    group "CompanySubdomain/SomeModule/Infrastructure" {
                        someModuleInfrastructure = component "some-module-infrastructure" "PostgreSQL repository adapter." "Rust crate" {
                            tags "Infrastructure"
                        }
                    }
                }
                group "Authorization/Iam" {
                    group "Authorization/Iam/Domain" {
                        iamDomain = component "iam-domain" "Policy epoch and audit value objects, the security audit event, the change, event envelope, change receipt and idempotency records, the policy epoch repository, security audit log, unit of work, change receipt and idempotency repository ports, the access token, credential and token rejection value objects, the access token verifier port, the token lifetime rule and the IAM value errors." "Rust crate" {
                            tags "Domain"
                        }
                    }
                    group "Authorization/Iam/Application" {
                        iamApplication = component "iam-application" "Policy epoch, change receipt and idempotent replay queries, the IAM error and its problem and GraphQL error mapping, the If-Match and Idempotency-Key extractors, the write response headers, the IAM REST router and GraphQL roots." "Rust crate" {
                            tags "Application"
                        }
                    }
                    group "Authorization/Iam/Infrastructure" {
                        iamInfrastructure = component "iam-infrastructure" "PostgreSQL policy epoch, change receipt and idempotency repositories, hash-chained security audit log and unit of work adapters, the JSON encoding of event envelopes, and the RS256 JWT access token verifier over hot-reloaded public keys." "Rust crate" {
                            tags "Infrastructure"
                        }
                    }
                }
                compositionRoot -> sharedApplication "Uses fallbacks and middleware"
                compositionRoot -> sharedInfrastructure "Builds buses, cache and pool"
                compositionRoot -> healthCheckApplication "Mounts the health route"
                compositionRoot -> healthCheckInfrastructure "Registers the probes"
                compositionRoot -> someModuleApplication "Mounts routes, registers handlers and subscribers"
                compositionRoot -> someModuleInfrastructure "Registers the repository"
                compositionRoot -> sharedDomain "Wires the bus, clock and UUID ports"
                compositionRoot -> healthCheckDomain "Collects the probes behind the HealthProbe port"
                compositionRoot -> someModuleDomain "Holds the repository behind the repository port"
                compositionRoot -> iamApplication "Mounts the IAM router and registers the policy epoch, change receipt and idempotent replay query handlers"
                compositionRoot -> iamInfrastructure "Registers the policy epoch, change receipt and idempotency repositories and the security audit log"
                compositionRoot -> iamDomain "Holds the adapters behind the policy epoch, change receipt and idempotency repository and security audit log ports"
                compositionRoot -> sharedLogging "Installs the log format and the panic hook"
                sharedApplication -> sharedDomain "Uses bus errors"
                sharedApplication -> sharedLogging "Logs failures"
                sharedInfrastructure -> sharedDomain "Implements bus, cache, clock and UUID ports"
                sharedInfrastructure -> sharedLogging "Wraps the credential of the database URL"
                healthCheckDomain -> sharedDomain "Uses the shared error type"
                healthCheckApplication -> healthCheckDomain "Runs probes through the HealthProbe port"
                healthCheckApplication -> sharedApplication "Returns problem documents"
                healthCheckApplication -> sharedDomain "Formats the error chain of a failed probe"
                healthCheckApplication -> sharedLogging "Logs failed probes"
                healthCheckInfrastructure -> healthCheckDomain "Implements HealthProbe"
                healthCheckInfrastructure -> sharedDomain "Uses the Cache port"
                someModuleDomain -> sharedDomain "Uses aggregate root, events and value objects"
                someModuleApplication -> someModuleDomain "Uses the aggregate and the repository port"
                someModuleApplication -> sharedDomain "Dispatches through the bus ports"
                someModuleApplication -> sharedApplication "Uses extractors and problem documents"
                someModuleApplication -> sharedLogging "Logs failed publications"
                someModuleInfrastructure -> someModuleDomain "Implements the repository port"
                someModuleInfrastructure -> sharedDomain "Uses shared value objects"
                iamDomain -> sharedDomain "Uses the shared error type"
                iamApplication -> iamDomain "Uses the policy epoch, the change receipt and idempotency records and their repository ports"
                iamApplication -> sharedDomain "Answers through the bus ports"
                iamApplication -> sharedApplication "Returns problem documents"
                iamApplication -> sharedLogging "Logs failures"
                iamInfrastructure -> iamDomain "Implements the policy epoch, change receipt and idempotency repository, security audit log and unit of work ports"
                iamInfrastructure -> sharedDomain "Uses the shared UUID value object"
                iamInfrastructure -> sharedLogging "Logs failures and scrubs the access records"
                sharedInfrastructure -> database "Opens the connection pool and applies migrations" "SQL over TCP"
                healthCheckInfrastructure -> database "Runs SELECT 1" "SQL over TCP"
                someModuleInfrastructure -> database "Reads and writes example_api_resources" "SQL over TCP"
                iamInfrastructure -> database "Reads and versions iam_policy_epoch, appends to and reads the security audit chain, writes the outbox, writes and reads change receipts and idempotency keys" "SQL over TCP"
            }
            customer -> edge "Uses VilnaCRM" "HTTPS"
            administrator -> edge "Administers IAM" "HTTPS"
            edge -> gateway "Forwards the requests of the public listener" "HTTP"
            gateway -> kafka "Reads iam.policy.state.v1" "Kafka, SASL SCRAM over TLS"
            control -> kafka "Produces iam.policy.state.v1 and iam.events.v1; consumes user.events.v1" "Kafka, SASL SCRAM over TLS"
            control -> database "Reads and writes iam_* tables" "SQL over TCP"
            gateway -> valkey "Rate-limit counters" "RESP"
            gateway -> accessLog "Decisions: through the log collector in the clusters, pushed in the development stack" "stdout, HTTP"
            control -> accessLog "Queries access decisions" "LogQL or LogsQL over HTTP"
            gateway -> kubernetesApi "Watches EndpointSlices" "HTTPS"
            control -> kubernetesApi "Lists gateway pods" "HTTPS"
            control -> gateway "Sync-Fence long polls" "HTTP"
            gateway -> control "Proxies authorized requests" "HTTP/1.1 or h2c"
            gateway -> federationRouter "Forwards authorized federated GraphQL requests over loopback; writes the applied supergraph file that the router polls" "HTTP over loopback, shared volume"
            federationRouter -> control "Fetches fields of the IAM subgraph" "GraphQL over HTTP"
        }
        deliveryPlatform -> system "Deploys it" "Kubernetes API"
        userService -> system.kafka "Produces user.events.v1" "Kafka"
        system.kafka -> notificationService "iam.events.v1" "Kafka"
        system.gateway -> upstreamServices "Proxies authorized requests" "HTTP/1.1 or h2c"
        system.federationRouter -> upstreamServices "Fetches fields of their subgraphs" "GraphQL over HTTP"
        system.gateway -> userService "Proxies authorized requests" "HTTP/1.1 or h2c"
        system.gateway -> notificationService "Proxies authorized requests" "HTTP/1.1 or h2c"
    }
    views {
        systemContext system "SystemContext" "The IAM API gateway, its callers and the systems it depends on." {
            include *
            autolayout lr
        }
        container system "Containers" "The gateway, its federation router sidecar, the control plane and the systems they depend on." {
            include *
            autolayout lr
        }
        component system.control "Components" "One component per workspace crate, grouped by bounded context and layer." {
            include *
            autolayout tb
        }
        styles {
            element "Person" {
                shape Person
            }
            element "Database" {
                shape Cylinder
            }
            element "Sidecar" {
                shape RoundedBox
            }
            element "External" {
                background #999999
                color #ffffff
            }
            element "Domain" {
                background #2e7d32
                color #ffffff
            }
            element "Application" {
                background #1565c0
                color #ffffff
            }
            element "Infrastructure" {
                background #6a1b9a
                color #ffffff
            }
        }
    }
}
