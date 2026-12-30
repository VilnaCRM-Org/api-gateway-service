//! Integration tests of the service binary: it is spawned as a process, with a cleared environment.

#[cfg(test)]
mod access_decisions;
#[cfg(test)]
mod access_log;
#[cfg(test)]
mod access_log_audit;
#[cfg(test)]
mod authentication;
#[cfg(test)]
mod bootstrap;
#[cfg(test)]
mod check_config;
#[cfg(test)]
mod concurrent_administrators;
#[cfg(test)]
mod configuration;
#[cfg(test)]
mod decision;
#[cfg(test)]
mod decision_corpus;
#[cfg(test)]
mod derived_state;
#[cfg(test)]
mod export;
#[cfg(test)]
mod fault_support;
#[cfg(test)]
mod gateway;
#[cfg(test)]
mod gateway_bootstrap;
#[cfg(test)]
mod gateway_bootstrap_equivalence;
#[cfg(test)]
mod gateway_docs;
#[cfg(test)]
mod gateway_drain;
#[cfg(test)]
mod gateway_graphql_ws;
#[cfg(test)]
mod gateway_pipeline;
#[cfg(test)]
mod gateway_rate_limit;
#[cfg(test)]
mod gateway_resilience;
#[cfg(test)]
mod gateway_router_readiness;
#[cfg(test)]
mod gateway_streams;
#[cfg(test)]
mod gateway_supergraph_file;
#[cfg(test)]
mod gateway_upstream;
#[cfg(test)]
mod healthcheck;
#[cfg(test)]
mod iam_bootstrap;
#[cfg(test)]
mod iam_request_validation;
#[cfg(test)]
mod log_leaks;
#[cfg(test)]
mod log_markers;
#[cfg(test)]
mod maintenance;
#[cfg(test)]
mod metrics;
#[cfg(test)]
mod migrate;
#[cfg(test)]
mod outbox_listener;
#[cfg(test)]
mod panic;
#[cfg(test)]
mod peer_readiness;
#[cfg(test)]
mod policy_resync;
#[cfg(test)]
mod publish_wait;
#[cfg(test)]
mod register_iam_specs;
#[cfg(test)]
mod rejected_attempts;
#[cfg(test)]
mod relay_lease;
#[cfg(test)]
mod relay_upkeep;
#[cfg(test)]
mod serve;
#[cfg(test)]
mod service_account_routes;
#[cfg(test)]
mod singleton_tasks;
#[cfg(test)]
mod supergraph_composition;
#[cfg(test)]
mod support;
#[cfg(test)]
mod sync_fence;
#[cfg(test)]
mod template_seams;
#[cfg(test)]
mod user_events;
