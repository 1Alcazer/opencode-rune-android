//! Temporal composability: scoped disposable tracking for atomic LIFO plugin teardown.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Category of side effect registered inside a plugin's temporary execution scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisposableKind {
    Capability(String),
    Hook(String),
    Command(String),
    Route(String),
    UiSurface(String),
    StateKey(String),
}

/// One undoable registration belonging to a plugin activation instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisposableEntry {
    pub seq: u64,
    pub plugin_id: String,
    pub kind: DisposableKind,
    pub label: String,
}

/// Per-plugin LIFO resource ledger ensuring unloading reverses every side effect cleanly.
#[derive(Clone, Debug, Default)]
pub struct DisposableLedger {
    next_seq: u64,
    by_plugin: BTreeMap<String, Vec<DisposableEntry>>,
}

impl DisposableLedger {
    /// Records a side effect created while activating `plugin_id`.
    pub fn record(&mut self, plugin_id: &str, kind: DisposableKind, label: impl Into<String>) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        self.by_plugin.entry(plugin_id.to_owned()).or_default().push(DisposableEntry {
            seq,
            plugin_id: plugin_id.to_owned(),
            kind,
            label: label.into(),
        });
        seq
    }

    /// Pops every registration owned by `plugin_id` in strict reverse (LIFO) creation order.
    pub fn dispose_plugin(&mut self, plugin_id: &str) -> Vec<DisposableEntry> {
        let mut entries = self.by_plugin.remove(plugin_id).unwrap_or_default();
        entries.reverse();
        entries
    }

    /// Reads active disposable registrations for `plugin_id` (useful for UI inspection).
    pub fn entries_for(&self, plugin_id: &str) -> &[DisposableEntry] {
        self.by_plugin.get(plugin_id).map_or(&[], Vec::as_slice)
    }

    /// Total number of tracked live disposables across all active plugins.
    pub fn total_active(&self) -> usize {
        self.by_plugin.values().map(Vec::len).sum()
    }
}
