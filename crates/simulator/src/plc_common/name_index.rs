// Adapted from the simulator v1 project (MIT OR Apache-2.0) Copyright (c) 2026 viccom — /home/ncpe/iot-git/simulator

//! Snapshot-aware `point name -> index` cache.
//!
//! `SharedPoints` snapshots are immutable and swapped as a whole. A
//! protocol server can therefore keep a name map keyed to one snapshot
//! and rebuild it only when `Arc::ptr_eq` says the snapshot changed.
//! This keeps per-write name lookups O(1) without hashing the table on
//! every frame.

use std::collections::HashMap;
use std::sync::Arc;

use crate::model::SharedPoints;

#[derive(Default)]
pub struct NameIndexCache {
    snapshot: Option<Arc<SharedPoints>>,
    names: HashMap<String, usize>,
}

impl NameIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Refresh if `snapshot` is a different allocation than the cached
    /// one. Returns `true` when the map was rebuilt (including the first
    /// call) so callers can clear protocol-side shadows on table swaps.
    pub fn refresh(&mut self, snapshot: &Arc<SharedPoints>) -> bool {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|cached| Arc::ptr_eq(cached, snapshot))
        {
            return false;
        }
        self.names.clear();
        self.names.reserve(snapshot.defs.len());
        for (i, def) in snapshot.defs.iter().enumerate() {
            self.names.insert(def.name.clone(), i);
        }
        self.snapshot = Some(snapshot.clone());
        true
    }

    pub fn get(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    #[allow(dead_code)] // used by the protocol servers' status paths later
    pub fn len(&self) -> usize {
        self.names.len()
    }
}

