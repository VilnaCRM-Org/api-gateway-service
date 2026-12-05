//! Test doubles, fixtures and seeded random data shared by the unit, integration and end-to-end
//! tests. This crate is test code: it is excluded from coverage and mutation by path.

pub mod access_log_query;
pub mod access_log_sink;
pub mod access_token;
pub mod anti_entropy;
pub mod boot_clock;
pub mod bulk_operation;
pub mod bus;
pub mod cache;
pub mod catalogue;
pub mod change_receipt;
pub mod clock;
pub mod decision_snapshot;
pub mod endpoint_watch;
pub mod expired_revocation_store;
pub mod federation;
pub mod fixture;
pub mod gateway_configuration;
pub mod gateway_snapshot;
pub mod graphql_permission;
pub mod graphql_spec;
pub mod id;
pub mod idempotency;
pub mod local_rate_limiter;
pub mod log;
pub mod maintenance_store;
pub mod openapi_spec;
pub mod outbox_store;
pub mod peer_freshness_client;
pub mod peer_freshness_reader;
pub mod policy_bootstrap_log;
pub mod policy_epoch;
pub mod policy_log_probe;
pub mod policy_log_producer;
pub mod policy_read;
pub mod policy_state_inventory;
pub mod policy_tail_log;
pub mod policy_view;
pub mod probe;
pub mod propagation_store;
pub mod publication_reader;
pub mod rate_limit_store;
pub mod rate_policy;
pub mod ready_peers;
pub mod repository;
pub mod request_digester;
pub mod rest_permission;
pub mod revocation;
pub mod rng;
pub mod role;
pub mod route;
pub mod security_audit;
pub mod seed;
pub mod singleton_leadership;
pub mod startup_lock;
pub mod task_state;
pub mod tls;
pub mod token;
pub mod token_lifetime_floor;
pub mod topic_inspector;
pub mod trusted_document;
pub mod unit_of_work;
pub mod upstream;
pub mod user_event_lag;
pub mod user_role;

/// Runs a future that completes without waiting for anything, such as the doubles of this crate.
#[cfg(test)]
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}
