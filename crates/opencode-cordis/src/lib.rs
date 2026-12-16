//! Cordis microkernel (`"everything is a plugin"`): dissolves the agent loop, router, session
//! store, sandbox, UI extensions, and live self-extension (**Creator Mode**) into composable
//! capabilities with:
//!
//! - **Temporal composability ([`scope`]):** every plugin registration creates a scoped disposable
//!   receipt in a LIFO [`DisposableLedger`]; unloading/hot-reloading atomically reverses every
//!   hook, route, guardrail, and state binding with zero dangling side effects.
//! - **Spatial composability ([`dag`]):** declarative `provides` / `requires` capabilities with
//!   cycle-checked topological activation and reactive cascading suspension/waking when a capability
//!   provider appears or disappears.
//! - **Dissolved core pipeline & Creator Mode ([`pipeline`]):** live JSON/rule-scriptable plugins
//!   and builtin subsystems (`core.agent_loop`, `core.router`, `core.session_store`,
//!   `core.sandbox`, `core.ui_chrome`) running priority-ordered interceptors across prompts, tool
//!   calls, routing, and sandbox checks.

#![forbid(unsafe_code)]

pub mod dag;
pub mod pipeline;
pub mod scope;

pub use dag::{CapabilityDag, CapabilityId, DagError, PluginDescriptor, PluginPhase};
pub use pipeline::{
    BuiltinHookKind, CordisEvent, CordisRuntime, CreatorPluginSpec, HookRule, InterceptAction,
    InterceptContext, InterceptOutcome, PluginMetrics, PluginOrigin,
};
pub use scope::{DisposableEntry, DisposableKind, DisposableLedger};
