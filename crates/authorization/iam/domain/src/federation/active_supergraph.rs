//! The stored supergraph (ADR 0034): the last composed supergraph that IAM keeps active, so the
//! last good supergraph survives a composition that fails.
//!
//! A change writes a new active supergraph through the unit of work, in the transaction and policy
//! version of the change; at most one stored supergraph is active.

use std::time::SystemTime;

use crate::value_object::content_hash::ContentHash;
use crate::value_object::policy_version::PolicyVersion;

/// A supergraph that a change makes the active one: the unit of work stores it with the policy
/// version of the change and deactivates the previous one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupergraphActivation {
    /// The sha256 of the SDL.
    pub content_hash: ContentHash,
    /// The printed supergraph SDL.
    pub sdl: String,
    /// When it was composed (from the `Clock` port).
    pub created_at: SystemTime,
}

/// The active supergraph as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSupergraph {
    /// The sha256 of the SDL.
    pub content_hash: ContentHash,
    /// The printed supergraph SDL.
    pub sdl: String,
    /// The policy version of the change that made it active.
    pub policy_version: PolicyVersion,
    /// When it was first composed.
    pub created_at: SystemTime,
}
