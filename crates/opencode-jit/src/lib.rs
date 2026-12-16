//! Trace-to-WASM JIT Distillation (`"Intelligence Compiles Down to Code"`):
//!
//! - [`profiler`]: Captures recurring tool trajectories, parameterizes inputs/invariants, and
//!   tracks distillation readiness and token savings.
//! - [`wasm_compiler`]: Emits valid WebAssembly v1 binary modules (`.wasm`) plus WAT disassembly
//!   encoding workflow control flow, linear memory payloads, host calls, and invariant guards.
//! - [`runtime`]: Executes compiled `.wasm` routines via `wasmi` with fuel/memory bounds at
//!   near-zero token cost and triggers clean `DeoptFrame` handoffs back to the LLM when an
//!   invariant fails, schema shifts, or an edge case appears, followed by automatic re-compilation.

#![forbid(unsafe_code)]

pub mod profiler;
pub mod runtime;
pub mod wasm_compiler;

pub use profiler::{
    CompiledRoutine, DistillTier, InvariantKind, InvariantSpec, ObservedStep, TraceSignature,
    WorkflowStep,
};
pub use runtime::{
    DeoptFrame, JitEngine, JitError, JitExecutionOutcome, StepExecutionLog, WorkspaceToolRunner,
};
pub use wasm_compiler::{CompiledWasmArtifact, compile_workflow_to_wasm};
