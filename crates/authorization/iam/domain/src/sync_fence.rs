//! The domain of Sync-Fence (FR-75, FR-76): the gateway pods the coordinator waits for, the rules
//! that decide which of them need a poll, and the outcome of a fenced write.

pub mod outcome;
pub mod pod;

pub use outcome::{FenceOutcome, FenceStatus};
pub use pod::{ContainerState, FencePlan, GatewayPod};

#[cfg(test)]
mod tests;
