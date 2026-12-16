//! Trajectory profiling, signature normalization, and workflow tier transitions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Optimization tier mirroring V8's interpreter -> baseline -> optimizing JIT -> deopt pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistillTier {
    InterpretedLlm,
    Profiling,
    CompiledWasm,
    Deoptimized,
}

/// Deterministic invariant verified inside WASM execution after each step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvariantKind {
    ExitZero = 0,
    OutputContains = 1,
    FileExists = 2,
    JsonHasKey = 3,
}

/// Typed guard checked by the compiled WASM module before advancing to the next step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvariantSpec {
    pub kind: InvariantKind,
    /// Target operand: expected substring, relative file path, or dotted JSON key.
    pub operand: String,
}

/// One normalized step in a compiled workflow DAG.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStep {
    pub name: String,
    pub tool: String,
    /// Parameterized command or operation string (uses `$param` placeholders where extracted).
    pub template: String,
    pub invariant: InvariantSpec,
}

/// Observed raw step streamed from a session turn or replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedStep {
    pub tool: String,
    pub command_or_args: String,
    pub exit_code: i32,
    pub output: String,
    pub est_tokens: u64,
}

/// Recurring trajectory profile accumulated by the Trace Profiler.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceSignature {
    pub signature_id: String,
    pub title: String,
    pub tier: DistillTier,
    pub seen_count: u32,
    pub avg_llm_tokens: u64,
    pub params: BTreeMap<String, String>,
    pub steps: Vec<WorkflowStep>,
}

/// Compiled WebAssembly workflow artifact tracked by the JIT engine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledRoutine {
    pub routine_id: String,
    pub signature_id: String,
    pub title: String,
    pub version: u32,
    pub tier: DistillTier,
    pub wasm_bytes_len: usize,
    pub wasm_path: String,
    pub wat_preview: String,
    pub steps: Vec<WorkflowStep>,
    pub compiled_runs: u64,
    pub deopt_count: u64,
    pub tokens_saved_total: u64,
    pub avg_llm_tokens_replaced: u64,
    pub last_deopt_reason: Option<String>,
}

/// Normalizes concrete steps and computes a stable BLAKE3 workflow signature hash.
pub fn profile_steps(
    title: &str,
    workspace_hint: &str,
    observed: &[ObservedStep],
    extra_params: BTreeMap<String, String>,
) -> TraceSignature {
    let mut hasher = blake3::Hasher::new();
    let mut steps = Vec::with_capacity(observed.len());
    let mut tokens = 0u64;
    let mut params = extra_params;
    if !workspace_hint.is_empty() {
        params.entry("workspace".into()).or_insert_with(|| workspace_hint.to_owned());
    }

    for (idx, obs) in observed.iter().enumerate() {
        tokens = tokens.saturating_add(obs.est_tokens.max(350));
        let normalized = if !workspace_hint.is_empty() && obs.command_or_args.contains(workspace_hint) {
            obs.command_or_args.replace(workspace_hint, "$workspace")
        } else {
            obs.command_or_args.clone()
        };
        let invariant = infer_invariant(obs);
        hasher.update(obs.tool.as_bytes());
        hasher.update(b":");
        hasher.update(normalized.as_bytes());
        hasher.update(b"\n");
        steps.push(WorkflowStep {
            name: format!("step_{idx}_{}", obs.tool),
            tool: obs.tool.clone(),
            template: normalized,
            invariant,
        });
    }

    let signature_id = format!("sig-{}", &hasher.finalize().to_hex()[..12]);
    TraceSignature {
        signature_id,
        title: title.to_owned(),
        tier: DistillTier::Profiling,
        seen_count: 1,
        avg_llm_tokens: tokens.max(1200),
        params,
        steps,
    }
}

fn infer_invariant(obs: &ObservedStep) -> InvariantSpec {
    if obs.output.trim_start().starts_with('{')
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(obs.output.trim())
        && let Some(first_key) = map.keys().next()
    {
        return InvariantSpec {
            kind: InvariantKind::JsonHasKey,
            operand: first_key.clone(),
        };
    }
    InvariantSpec {
        kind: InvariantKind::ExitZero,
        operand: String::new(),
    }
}

/// Applies `$param` substitution before emitting/running a workflow command.
pub fn materialize_template(template: &str, params: &BTreeMap<String, String>) -> String {
    let mut out = template.to_owned();
    for (k, v) in params {
        let needle = format!("${k}");
        if out.contains(&needle) {
            out = out.replace(&needle, v);
        }
    }
    out
}
