//! Spatial composability: declarative capability dependency resolution (provides/requires)
//! with topological ordering, cycle rejection, and cascading suspend/resume transitions.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Named capability token provided or required by a Cordis plugin (for example `core.sandbox`
/// or `vcs.review`).
pub type CapabilityId = String;

/// Execution lifecycle state of a plugin in the Cordis microkernel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginPhase {
    /// Disabled intentionally by the user or kernel policy.
    Disabled,
    /// Enabled, waiting on one or more required capabilities to become active.
    WaitingFor(Vec<CapabilityId>),
    /// Active with all required capabilities resolved and wired into the kernel.
    Active,
    /// Activation or validation failed (contains human-readable diagnostic).
    Failed(String),
}

/// Declarative capability contract for a plugin node in the spatial DAG.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub id: String,
    pub title: String,
    pub version: String,
    pub description: String,
    pub provides: Vec<CapabilityId>,
    pub requires: Vec<CapabilityId>,
    pub optional_requires: Vec<CapabilityId>,
    /// Execution priority for hooks registered by this plugin (lower runs earlier).
    pub priority: i32,
}

/// Errors emitted while validating or solving the capability DAG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DagError {
    EmptyPluginId,
    Cycle(Vec<String>),
}

impl fmt::Display for DagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPluginId => f.write_str("plugin id must not be empty"),
            Self::Cycle(nodes) => write!(f, "capability dependency cycle: {}", nodes.join(" -> ")),
        }
    }
}

impl std::error::Error for DagError {}

/// Solved activation plan produced by [`CapabilityDag::solve`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DagPlan {
    /// Plugins that can be activated immediately in exact dependency-safe order.
    pub activation_order: Vec<String>,
    /// Enabled plugins waiting on unsatisfied capabilities.
    pub waiting: BTreeMap<String, Vec<CapabilityId>>,
    /// Map of active capability -> providing plugin id.
    pub active_providers: BTreeMap<CapabilityId, String>,
}

/// Reactive dependency resolver tracking enabled states across all registered plugins.
#[derive(Clone, Debug, Default)]
pub struct CapabilityDag {
    descriptors: BTreeMap<String, PluginDescriptor>,
    enabled: BTreeSet<String>,
}

impl CapabilityDag {
    /// Inserts or updates a plugin descriptor. Returns `Err` if `desc.id` is empty.
    pub fn upsert(&mut self, desc: PluginDescriptor, is_enabled: bool) -> Result<(), DagError> {
        if desc.id.trim().is_empty() {
            return Err(DagError::EmptyPluginId);
        }
        let id = desc.id.clone();
        self.descriptors.insert(id.clone(), desc);
        if is_enabled {
            self.enabled.insert(id);
        } else {
            self.enabled.remove(&id);
        }
        Ok(())
    }

    /// Removes a plugin descriptor cleanly.
    pub fn remove(&mut self, id: &str) -> bool {
        self.enabled.remove(id);
        self.descriptors.remove(id).is_some()
    }

    /// Marks `id` enabled or disabled without forgetting its descriptor.
    pub fn set_enabled(&mut self, id: &str, is_enabled: bool) -> bool {
        if !self.descriptors.contains_key(id) {
            return false;
        }
        if is_enabled {
            self.enabled.insert(id.to_owned());
        } else {
            self.enabled.remove(id);
        }
        true
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.enabled.contains(id)
    }

    pub fn get(&self, id: &str) -> Option<&PluginDescriptor> {
        self.descriptors.get(id)
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &PluginDescriptor> {
        self.descriptors.values()
    }

    /// Solves the fixed-point maximal active subgraph and returns an acyclic topological boot order.
    /// Rejects dependency cycles among enabled plugins.
    pub fn solve(&self) -> Result<DagPlan, DagError> {
        // Compute maximal activatable set via monotone fixed-point pruning.
        let mut candidates: BTreeSet<String> = self.enabled.iter().cloned().collect();
        loop {
            let mut active_caps = BTreeSet::new();
            for id in &candidates {
                if let Some(d) = self.descriptors.get(id) {
                    for cap in &d.provides {
                        active_caps.insert(cap.clone());
                    }
                }
            }
            let next: BTreeSet<String> = candidates
                .iter()
                .filter(|id| {
                    self.descriptors.get(id.as_str()).is_some_and(|d| {
                        d.requires.iter().all(|req| active_caps.contains(req))
                    })
                })
                .cloned()
                .collect();
            if next.len() == candidates.len() {
                break;
            }
            candidates = next;
        }

        let mut active_providers: BTreeMap<CapabilityId, String> = BTreeMap::new();
        for id in &candidates {
            if let Some(d) = self.descriptors.get(id) {
                for cap in &d.provides {
                    active_providers.entry(cap.clone()).or_insert_with(|| id.clone());
                }
            }
        }

        // Compute missing requirements for every enabled plugin outside `candidates`.
        let mut waiting = BTreeMap::new();
        for id in &self.enabled {
            if candidates.contains(id) {
                continue;
            }
            if let Some(d) = self.descriptors.get(id) {
                let missing: Vec<String> = d
                    .requires
                    .iter()
                    .filter(|req| !active_providers.contains_key(req.as_str()))
                    .cloned()
                    .collect();
                waiting.insert(id.clone(), missing);
            }
        }

        // Build adjacency list & in-degrees among `candidates` using hard `requires` edges
        // (`optional_requires` bind softly at runtime without introducing false topological cycles).
        let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in &candidates {
            deps.entry(id.clone()).or_default();
            rev.entry(id.clone()).or_default();
            let Some(d) = self.descriptors.get(id) else {
                continue;
            };
            for cap in &d.requires {
                if let Some(provider) = active_providers.get(cap)
                    && provider != id
                {
                    if let Some(set) = deps.get_mut(id) {
                        set.insert(provider.clone());
                    }
                    rev.entry(provider.clone()).or_default().push(id.clone());
                }
            }
        }

        let mut indegree: BTreeMap<String, usize> = deps
            .iter()
            .map(|(k, v)| (k.clone(), v.len()))
            .collect();
        let mut ready: VecDeque<String> = indegree
            .iter()
            .filter_map(|(k, &deg)| (deg == 0).then(|| k.clone()))
            .collect();
        let mut activation_order = Vec::with_capacity(candidates.len());

        while let Some(node) = ready.pop_front() {
            activation_order.push(node.clone());
            if let Some(children) = rev.get(&node) {
                for child in children {
                    if let Some(deg) = indegree.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            ready.push_back(child.clone());
                        }
                    }
                }
            }
        }

        if activation_order.len() != candidates.len() {
            let stuck: Vec<String> = indegree
                .into_iter()
                .filter_map(|(k, deg)| (deg > 0).then_some(k))
                .collect();
            return Err(DagError::Cycle(stuck));
        }

        Ok(DagPlan { activation_order, waiting, active_providers })
    }
}
