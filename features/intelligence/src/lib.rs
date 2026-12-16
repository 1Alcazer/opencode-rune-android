//! OpenCode Rune Intelligence Studio:
//! - **Cordis ("Everything Is a Plugin") + Creator Mode:** Dissolved microkernel capabilities,
//!   temporal LIFO unloading, spatial DAG resolution, live interceptors, and Creator extensions.
//! - **CoW Transactional Worlds:** BLAKE3 CoW snapshots, local SQLite checkpoints, 2PC outbound
//!   API staging proxy, 4-way speculative parallel branching, and backward/forward time-travel.
//! - **Trace-to-WASM JIT Distillation:** Tool-call profiler, real `.wasm` bytecode compiler, zero-token
//!   `wasmi` execution, and automatic `DeoptFrame` handback to the LLM + re-compilation.

#![forbid(unsafe_code)]

pub mod state;
pub mod view;

pub use state::{
    ActiveTab, CreatorRuleKind, IntelligenceHost, IntelligenceState, active_world_dir,
    bootstrap, commit_staged_api_calls, compile_selected_trace, create_creator_extension,
    create_creator_template, capture_step_now, fork_four_worlds, open_dialog, poll_async,
    replay_from_selected_world, rollback_staged_api_calls, run_compiled_wasm,
    scrub_to_selected_world, send_deopt_to_composer, toggle_cordis_plugin, unload_cordis_plugin,
    capture_and_distill_custom, close_dialog,
};
pub use view::layer;
