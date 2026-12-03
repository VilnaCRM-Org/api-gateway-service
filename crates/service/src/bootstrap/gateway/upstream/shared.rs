//! A map that requests read without a lock (Story 2.4 of #23, FR-11).
//!
//! The map is copied on write: a reader loads the current map from an [`ArcSwap`] and finds its
//! entry without a lock, and an entry is shared as an `Arc`, so its own atomic counters or lock
//! are what a request touches. Only the first request of a new key takes the lock of the map, to
//! publish a copy that holds it; keys are few (upstreams, endpoints, client settings) and stable.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

use arc_swap::ArcSwap;

/// A map whose entries are read without a lock and added under one.
#[derive(Debug)]
pub(super) struct SharedMap<K, V> {
    entries: ArcSwap<HashMap<K, Arc<V>>>,
    growing: Mutex<()>,
}

impl<K, V> SharedMap<K, V>
where
    K: Eq + Hash,
{
    /// An empty map.
    #[must_use]
    pub(super) fn new() -> Self {
        Self {
            entries: ArcSwap::from_pointee(HashMap::new()),
            growing: Mutex::new(()),
        }
    }

    /// The entry of `key`, when there is one.
    pub(super) fn get<Q>(&self, key: &Q) -> Option<Arc<V>>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.load().get(key).cloned()
    }

    /// The entry of `key`; when there is none, `make` builds the owned key and the value.
    pub(super) fn get_or_insert<Q>(&self, key: &Q, make: impl FnOnce() -> (K, V)) -> Arc<V>
    where
        K: Borrow<Q> + Clone,
        Q: Eq + Hash + ?Sized,
    {
        self.get(key).unwrap_or_else(|| self.grow(key, make))
    }

    /// Publishes a copy of the map that holds the entry of `key`, unless another request
    /// published it since the entry was looked for.
    fn grow<Q>(&self, key: &Q, make: impl FnOnce() -> (K, V)) -> Arc<V>
    where
        K: Borrow<Q> + Clone,
        Q: Eq + Hash + ?Sized,
    {
        let _growing = self.growing.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.entries.load_full();
        if let Some(found) = current.get(key) {
            return Arc::clone(found);
        }
        let mut next = HashMap::clone(&current);
        let (owned, value) = make();
        let value = Arc::new(value);
        next.insert(owned, Arc::clone(&value));
        self.entries.store(Arc::new(next));
        value
    }

    /// How many entries the map holds.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.load().len()
    }
}

#[cfg(test)]
mod tests;
