//! Sandboxed `wasmi 1.1` Trace-to-WASM execution engine, de-optimization traps, and
//! automatic workflow recompilation.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use wasmi::{Caller, Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

use crate::profiler::{
    CompiledRoutine, DistillTier, ObservedStep, TraceSignature, WorkflowStep,
    materialize_template, profile_steps,
};
use crate::wasm_compiler::compile_workflow_to_wasm;

const FUEL_BUDGET: u64 = 10_000_000;
const MAX_LINEAR_MEM: usize = 16 * 1024 * 1024;

/// Tool callback used inside `env.exec_step` and invariant verification inside WASM runtime.
pub trait ToolExecBackend: Send + Sync {
    fn execute(&self, workspace: &Path, tool: &str, command_or_args: &str) -> (i32, String);
}

/// Real workspace shell/file executor running natively inside the workspace directory.
#[derive(Default)]
pub struct WorkspaceToolRunner;

impl ToolExecBackend for WorkspaceToolRunner {
    fn execute(&self, workspace: &Path, tool: &str, command_or_args: &str) -> (i32, String) {
        if tool == "read_file" || tool == "read" {
            let path = Path::new(command_or_args.trim());
            let target = if path.is_absolute() {
                path.to_path_buf()
            } else {
                workspace.join(path)
            };
            return match fs::read_to_string(&target) {
                Ok(txt) => (0, txt),
                Err(e) => (1, format!("{}: {e}", target.display())),
            };
        }
        let shell = if Path::new("/system/bin/sh").exists() {
            "/system/bin/sh"
        } else {
            "sh"
        };
        match Command::new(shell).arg("-c").arg(command_or_args).current_dir(workspace).output() {
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                let err = String::from_utf8_lossy(&out.stderr);
                if !err.trim().is_empty() {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&err);
                }
                (code, text)
            }
            Err(e) => (1, e.to_string()),
        }
    }
}

/// Structured step execution record inside a WASM workflow run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepExecutionLog {
    pub step_idx: usize,
    pub step_name: String,
    pub exit_code: i32,
    pub invariant_passed: bool,
    pub output_preview: String,
}

/// Captured V8-style de-optimization state handing control seamlessly back to the LLM loop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeoptFrame {
    pub routine_id: String,
    pub version: u32,
    pub failed_step_idx: usize,
    pub step_name: String,
    pub reason: String,
    pub actual_exit: i32,
    pub actual_output: String,
    pub completed_steps: Vec<StepExecutionLog>,
    pub llm_recovery_prompt: String,
}

/// Result of running a compiled `.wasm` routine cleanly in `wasmi`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JitExecutionOutcome {
    pub routine_id: String,
    pub succeeded: bool,
    pub duration_us: u64,
    pub tokens_spent: u64,
    pub tokens_saved: u64,
    pub steps_executed: Vec<StepExecutionLog>,
    pub deopt: Option<DeoptFrame>,
}

#[derive(Debug)]
pub enum JitError {
    Io(std::io::Error),
    UnknownRoutine(String),
    UnknownSignature(String),
    Wasm(String),
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "JIT IO error: {e}"),
            Self::UnknownRoutine(id) => write!(f, "unknown compiled routine: {id}"),
            Self::UnknownSignature(id) => write!(f, "unknown trace signature: {id}"),
            Self::Wasm(msg) => write!(f, "WASM JIT error: {msg}"),
        }
    }
}

impl std::error::Error for JitError {}

impl From<std::io::Error> for JitError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

struct GuestState {
    limits: StoreLimits,
    routine_id: String,
    version: u32,
    workspace: PathBuf,
    params: BTreeMap<String, String>,
    runner: Arc<dyn ToolExecBackend>,
    logs: Vec<StepExecutionLog>,
    last_exit: i32,
    last_output: String,
    deopt: Option<DeoptFrame>,
}

/// Complete Trace-to-WASM JIT Distillation Engine.
pub struct JitEngine {
    jit_dir: PathBuf,
    engine: Engine,
    signatures: BTreeMap<String, TraceSignature>,
    routines: BTreeMap<String, CompiledRoutine>,
    event_log: VecDeque<String>,
    runner: Arc<dyn ToolExecBackend>,
}

impl JitEngine {
    pub fn open(jit_dir: PathBuf, auto_seed: bool) -> Result<Self, JitError> {
        fs::create_dir_all(&jit_dir)?;
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        let engine = Engine::new(&cfg);
        let mut jit = Self {
            jit_dir,
            engine,
            signatures: BTreeMap::new(),
            routines: BTreeMap::new(),
            event_log: VecDeque::with_capacity(128),
            runner: Arc::new(WorkspaceToolRunner),
        };
        let _ = jit.load_index();
        if auto_seed && jit.signatures.is_empty() && jit.routines.is_empty() {
            jit.seed_default_workflows();
        }
        Ok(jit)
    }

    pub fn set_runner(&mut self, runner: Arc<dyn ToolExecBackend>) {
        self.runner = runner;
    }

    pub fn signatures(&self) -> Vec<&TraceSignature> {
        self.signatures.values().collect()
    }

    pub fn routines(&self) -> Vec<&CompiledRoutine> {
        self.routines.values().collect()
    }

    pub fn routine(&self, id: &str) -> Option<&CompiledRoutine> {
        self.routines.get(id)
    }

    pub fn logs(&self) -> &VecDeque<String> {
        &self.event_log
    }

    pub fn total_tokens_saved(&self) -> u64 {
        self.routines.values().map(|r| r.tokens_saved_total).sum()
    }

    fn note(&mut self, msg: impl Into<String>) {
        if self.event_log.len() >= 128 {
            self.event_log.pop_front();
        }
        self.event_log.push_back(msg.into());
    }

    /// Profiles a session trajectory and auto-compiles to `.wasm` once `seen_count >= threshold`.
    pub fn record_trace(
        &mut self,
        title: &str,
        workspace_hint: &str,
        observed: &[ObservedStep],
        params: BTreeMap<String, String>,
        compile_threshold: u32,
    ) -> Result<(TraceSignature, Option<CompiledRoutine>), JitError> {
        let mut sig = profile_steps(title, workspace_hint, observed, params);
        if let Some(existing) = self.signatures.get_mut(&sig.signature_id) {
            existing.seen_count = existing.seen_count.saturating_add(1);
            existing.avg_llm_tokens = (existing.avg_llm_tokens + sig.avg_llm_tokens) / 2;
            sig = existing.clone();
        } else {
            self.signatures.insert(sig.signature_id.clone(), sig.clone());
        }

        self.note(format!(
            "Profiled '{}' ({}, seen {}x, ~{} LLM tokens/run)",
            sig.title, sig.signature_id, sig.seen_count, sig.avg_llm_tokens
        ));

        let compiled = if sig.seen_count >= compile_threshold {
            Some(self.compile_signature(&sig.signature_id)?)
        } else {
            None
        };
        let _ = self.save_index();
        Ok((sig, compiled))
    }

    /// Distills a profiled trajectory signature immediately into a validated `.wasm` binary!
    pub fn compile_signature(&mut self, signature_id: &str) -> Result<CompiledRoutine, JitError> {
        let sig = self
            .signatures
            .get_mut(signature_id)
            .ok_or_else(|| JitError::UnknownSignature(signature_id.to_owned()))?;
        sig.tier = DistillTier::CompiledWasm;
        let title = sig.title.clone();
        let steps = sig.steps.clone();
        let avg_tokens = sig.avg_llm_tokens;
        let routine_id = format!("jit-{}", signature_id.trim_start_matches("sig-"));
        let existing_ver = self.routines.get(&routine_id).map_or(0, |r| r.version);
        let version = existing_ver.saturating_add(1);
        let artifact = compile_workflow_to_wasm(&routine_id, &steps);

        // Validate generated WebAssembly module cleanly via wasmi!
        Module::new(&self.engine, &artifact.wasm_bytes)
            .map_err(|e| JitError::Wasm(format!("module validation failed: {e}")))?;

        let wasm_path = self.jit_dir.join(format!("{routine_id}_v{version}.wasm"));
        fs::write(&wasm_path, &artifact.wasm_bytes)?;

        let existing = self.routines.get(&routine_id);
        let routine = CompiledRoutine {
            routine_id: routine_id.clone(),
            signature_id: signature_id.to_owned(),
            title,
            version,
            tier: DistillTier::CompiledWasm,
            wasm_bytes_len: artifact.wasm_bytes.len(),
            wasm_path: wasm_path.to_string_lossy().into_owned(),
            wat_preview: artifact.wat_preview,
            steps,
            compiled_runs: existing.map_or(0, |r| r.compiled_runs),
            deopt_count: existing.map_or(0, |r| r.deopt_count),
            tokens_saved_total: existing.map_or(0, |r| r.tokens_saved_total),
            avg_llm_tokens_replaced: avg_tokens,
            last_deopt_reason: None,
        };
        self.routines.insert(routine_id.clone(), routine.clone());
        self.note(format!(
            "Distilled '{}' -> {} v{} ({} bytes WASM)",
            routine.title, routine.routine_id, version, routine.wasm_bytes_len
        ));
        let _ = self.save_index();
        Ok(routine)
    }

    /// Executes compiled routine `.wasm` via `wasmi` with 0 LLM tokens, cleanly handling
    /// `DeoptFrame` traps back to the LLM if any invariant fails.
    pub fn execute_routine(
        &mut self,
        routine_id: &str,
        workspace: &Path,
        param_overrides: Option<BTreeMap<String, String>>,
    ) -> Result<JitExecutionOutcome, JitError> {
        let routine = self
            .routines
            .get(routine_id)
            .cloned()
            .ok_or_else(|| JitError::UnknownRoutine(routine_id.to_owned()))?;
        let wasm_bytes = fs::read(&routine.wasm_path)?;
        let module = Module::new(&self.engine, &wasm_bytes)
            .map_err(|e| JitError::Wasm(format!("wasm load failed: {e}")))?;

        let mut params = self
            .signatures
            .get(&routine.signature_id)
            .map(|s| s.params.clone())
            .unwrap_or_default();
        params.insert("workspace".into(), workspace.to_string_lossy().into_owned());
        if let Some(ov) = param_overrides {
            params.extend(ov);
        }

        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_LINEAR_MEM)
            .instances(1)
            .memories(1)
            .build();
        let state = GuestState {
            limits,
            routine_id: routine.routine_id.clone(),
            version: routine.version,
            workspace: workspace.to_path_buf(),
            params,
            runner: Arc::clone(&self.runner),
            logs: Vec::new(),
            last_exit: 0,
            last_output: String::new(),
            deopt: None,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store
            .set_fuel(FUEL_BUDGET)
            .map_err(|e| JitError::Wasm(e.to_string()))?;

        let mut linker = <Linker<GuestState>>::new(&self.engine);
        linker
            .func_wrap(
                "env",
                "exec_step",
                |mut caller: Caller<'_, GuestState>, step_idx: i32, ptr: i32, len: i32| -> i32 {
                    let payload = read_guest_str(&mut caller, ptr, len).unwrap_or_default();
                    let parsed: serde_json::Value =
                        serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null);
                    let tool = parsed["tool"].as_str().unwrap_or("bash").to_owned();
                    let name = parsed["name"].as_str().unwrap_or("step").to_owned();
                    let template = parsed["template"].as_str().unwrap_or("").to_owned();
                    let cmd = materialize_template(&template, &caller.data().params);
                    let (exit_code, output) = caller
                        .data()
                        .runner
                        .execute(&caller.data().workspace, &tool, &cmd);
                    let st = caller.data_mut();
                    st.last_exit = exit_code;
                    st.last_output = output.clone();
                    let preview: String = output.chars().take(240).collect();
                    st.logs.push(StepExecutionLog {
                        step_idx: step_idx.max(0) as usize,
                        step_name: name,
                        exit_code,
                        invariant_passed: true,
                        output_preview: preview,
                    });
                    exit_code
                },
            )
            .map_err(|e| JitError::Wasm(e.to_string()))?;

        linker
            .func_wrap(
                "env",
                "check_invariant",
                |mut caller: Caller<'_, GuestState>,
                 _step_idx: i32,
                 kind_raw: i32,
                 ptr: i32,
                 len: i32|
                 -> i32 {
                    let operand = read_guest_str(&mut caller, ptr, len).unwrap_or_default();
                    let passed = {
                        let st = caller.data();
                        match kind_raw {
                            0 => st.last_exit == 0,
                            1 => st.last_exit == 0 && st.last_output.contains(&operand),
                            2 => {
                                let p = Path::new(operand.trim());
                                let target = if p.is_absolute() {
                                    p.to_path_buf()
                                } else {
                                    st.workspace.join(p)
                                };
                                target.exists()
                            }
                            3 => {
                                serde_json::from_str::<serde_json::Value>(st.last_output.trim())
                                    .is_ok_and(|v| v.get(&operand).is_some())
                            }
                            _ => false,
                        }
                    };
                    if let Some(last) = caller.data_mut().logs.last_mut() {
                        last.invariant_passed = passed;
                    }
                    if passed { 1 } else { 0 }
                },
            )
            .map_err(|e| JitError::Wasm(e.to_string()))?;

        linker
            .func_wrap(
                "env",
                "trigger_deopt",
                |mut caller: Caller<'_, GuestState>, step_idx: i32, ptr: i32, len: i32| -> i32 {
                    let reason = read_guest_str(&mut caller, ptr, len)
                        .unwrap_or_else(|| "invariant violated".into());
                    let idx = step_idx.max(0) as usize;
                    let st = caller.data_mut();
                    let step_name = st
                        .logs
                        .get(idx)
                        .map(|l| l.step_name.clone())
                        .unwrap_or_else(|| format!("step_{idx}"));
                    let llm_recovery_prompt = format!(
                        "WASM JIT de-optimization at {} v{} step #{} ({}): {}.\n\
                         Exit code: {}\nOutput:\n{}\n\
                         Resolve this anomaly and re-verify so the JIT compiler can re-distill the updated path.",
                        st.routine_id, st.version, idx, step_name, reason, st.last_exit, st.last_output
                    );
                    st.deopt = Some(DeoptFrame {
                        routine_id: st.routine_id.clone(),
                        version: st.version,
                        failed_step_idx: idx,
                        step_name,
                        reason,
                        actual_exit: st.last_exit,
                        actual_output: st.last_output.clone(),
                        completed_steps: st.logs.clone(),
                        llm_recovery_prompt,
                    });
                    1
                },
            )
            .map_err(|e| JitError::Wasm(e.to_string()))?;

        let start = Instant::now();
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| JitError::Wasm(format!("instantiate failed: {e}")))?;
        let entry = instance
            .get_typed_func::<(), i32>(&store, "run_workflow")
            .map_err(|e| JitError::Wasm(format!("missing run_workflow: {e}")))?;
        let ret = entry
            .call(&mut store, ())
            .map_err(|e| JitError::Wasm(format!("wasm execution trapped: {e}")))?;
        let elapsed_us = start.elapsed().as_micros() as u64;

        let final_state = store.into_data();
        let succeeded = ret == 0 && final_state.deopt.is_none();
        let tokens_saved = if succeeded {
            routine.avg_llm_tokens_replaced
        } else {
            0
        };

        if let Some(entry_mut) = self.routines.get_mut(&routine.routine_id) {
            if succeeded {
                entry_mut.compiled_runs = entry_mut.compiled_runs.saturating_add(1);
                entry_mut.tokens_saved_total =
                    entry_mut.tokens_saved_total.saturating_add(tokens_saved);
                entry_mut.tier = DistillTier::CompiledWasm;
            } else {
                entry_mut.deopt_count = entry_mut.deopt_count.saturating_add(1);
                entry_mut.tier = DistillTier::Deoptimized;
                entry_mut.last_deopt_reason =
                    final_state.deopt.as_ref().map(|d| d.reason.clone());
            }
        }
        if let Some(sig_mut) = self.signatures.get_mut(&routine.signature_id) {
            sig_mut.tier = if succeeded {
                DistillTier::CompiledWasm
            } else {
                DistillTier::Deoptimized
            };
        }

        if let Some(d) = &final_state.deopt {
            self.note(format!(
                "DEOPT trapped on {} step #{}: {} — handing back to LLM",
                routine.routine_id, d.failed_step_idx, d.reason
            ));
        } else {
            self.note(format!(
                "Executed {} v{} in {} us (0 LLM tokens, saved ~{} tokens)",
                routine.routine_id, routine.version, elapsed_us, tokens_saved
            ));
        }
        let _ = self.save_index();

        Ok(JitExecutionOutcome {
            routine_id: routine.routine_id,
            succeeded,
            duration_us: elapsed_us,
            tokens_spent: 0,
            tokens_saved,
            steps_executed: final_state.logs,
            deopt: final_state.deopt,
        })
    }

    /// Patches a de-optimized routine's step & invariant after anomaly resolution and re-compiles `v(n+1).wasm`.
    pub fn recompile_after_deopt(
        &mut self,
        routine_id: &str,
        patched_steps: Vec<WorkflowStep>,
    ) -> Result<CompiledRoutine, JitError> {
        let sig_id = self
            .routines
            .get(routine_id)
            .ok_or_else(|| JitError::UnknownRoutine(routine_id.to_owned()))?
            .signature_id
            .clone();
        if let Some(sig) = self.signatures.get_mut(&sig_id) {
            sig.steps = patched_steps;
            sig.seen_count = sig.seen_count.saturating_add(1);
        }
        self.compile_signature(&sig_id)
    }

    fn seed_default_workflows(&mut self) {
        let steps = vec![
            ObservedStep {
                tool: "bash".into(),
                command_or_args: "pwd && ls -1".into(),
                exit_code: 0,
                output: "workspace".into(),
                est_tokens: 1100,
            },
            ObservedStep {
                tool: "bash".into(),
                command_or_args: "if [ -d .git ]; then git status --short; else echo clean; fi".into(),
                exit_code: 0,
                output: "clean".into(),
                est_tokens: 1450,
            },
        ];
        let _ = self.record_trace(
            "Workspace Health & Git Status Audit",
            "",
            &steps,
            BTreeMap::new(),
            1,
        );
    }

    fn index_path(&self) -> PathBuf {
        self.jit_dir.join("index.json")
    }

    fn save_index(&self) -> std::io::Result<()> {
        #[derive(Serialize)]
        struct JitIndex<'a> {
            signatures: &'a BTreeMap<String, TraceSignature>,
            routines: &'a BTreeMap<String, CompiledRoutine>,
        }
        let raw = serde_json::to_string_pretty(&JitIndex {
            signatures: &self.signatures,
            routines: &self.routines,
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(self.index_path(), raw)
    }

    fn load_index(&mut self) -> std::io::Result<()> {
        #[derive(Deserialize)]
        struct JitIndex {
            signatures: BTreeMap<String, TraceSignature>,
            routines: BTreeMap<String, CompiledRoutine>,
        }
        let p = self.index_path();
        if !p.is_file() {
            return Ok(());
        }
        let raw = fs::read_to_string(p)?;
        let parsed: JitIndex = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        self.signatures = parsed.signatures;
        self.routines = parsed.routines;
        Ok(())
    }
}

fn read_guest_str(caller: &mut Caller<'_, GuestState>, ptr: i32, len: i32) -> Option<String> {
    if ptr < 0 || len < 0 || len > 1024 * 1024 {
        return None;
    }
    let mem = caller.get_export("memory")?.into_memory()?;
    let mut buf = vec![0u8; len as usize];
    mem.read(caller, ptr as usize, &mut buf).ok()?;
    String::from_utf8(buf).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiler::{InvariantKind, InvariantSpec};

    struct ScriptedRunner {
        fail_on: std::sync::atomic::AtomicBool,
    }

    impl ToolExecBackend for ScriptedRunner {
        fn execute(&self, _ws: &Path, _tool: &str, cmd: &str) -> (i32, String) {
            if self.fail_on.load(std::sync::atomic::Ordering::Relaxed) && cmd.contains("step2") {
                return (2, "{\"error\":\"schema_shifted\"}".into());
            }
            (0, format!("{{\"ok\":true,\"cmd\":\"{cmd}\"}}"))
        }
    }

    #[test]
    fn profile_distill_execute_deopt_and_recompile_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let mut jit = JitEngine::open(dir.path().join("jit"), false).unwrap();
        let runner = Arc::new(ScriptedRunner {
            fail_on: std::sync::atomic::AtomicBool::new(false),
        });
        jit.set_runner(runner.clone());

        let trace = vec![
            ObservedStep {
                tool: "bash".into(),
                command_or_args: "step1 $workspace".into(),
                exit_code: 0,
                output: "{\"ok\":true}".into(),
                est_tokens: 1500,
            },
            ObservedStep {
                tool: "bash".into(),
                command_or_args: "step2 check".into(),
                exit_code: 0,
                output: "{\"ok\":true}".into(),
                est_tokens: 1700,
            },
        ];

        // First sighting stays in Profiling tier; second sighting auto-compiles to .wasm!
        let (sig, first) = jit.record_trace("Release pipeline", "/proj", &trace, BTreeMap::new(), 2).unwrap();
        assert!(first.is_none());
        assert_eq!(sig.seen_count, 1);

        let (_sig2, compiled) = jit.record_trace("Release pipeline", "/proj", &trace, BTreeMap::new(), 2).unwrap();
        let routine = compiled.unwrap();
        assert!(routine.wasm_bytes_len > 60);
        assert!(routine.wat_preview.contains("(func (export \"run_workflow\")"));

        // Execute compiled WASM with 0 LLM tokens.
        let run1 = jit.execute_routine(&routine.routine_id, dir.path(), None).unwrap();
        assert!(run1.succeeded);
        assert_eq!(run1.tokens_spent, 0);
        assert_eq!(run1.tokens_saved, 3200);
        assert_eq!(run1.steps_executed.len(), 2);

        // Now inject an unexpected schema shift -> triggers automatic DeoptFrame!
        runner.fail_on.store(true, std::sync::atomic::Ordering::Relaxed);
        let run2 = jit.execute_routine(&routine.routine_id, dir.path(), None).unwrap();
        assert!(!run2.succeeded);
        let deopt = run2.deopt.unwrap();
        assert_eq!(deopt.failed_step_idx, 1);
        assert!(deopt.llm_recovery_prompt.contains("schema_shifted"));

        // Re-compile v2 cleanly after LLM handles edge case.
        runner.fail_on.store(false, std::sync::atomic::Ordering::Relaxed);
        let v2 = jit
            .recompile_after_deopt(
                &routine.routine_id,
                vec![WorkflowStep {
                    name: "patched_step".into(),
                    tool: "bash".into(),
                    template: "step1_v2 $workspace".into(),
                    invariant: InvariantSpec {
                        kind: InvariantKind::JsonHasKey,
                        operand: "ok".into(),
                    },
                }],
            )
            .unwrap();
        assert_eq!(v2.version, 2);
        let run3 = jit.execute_routine(&v2.routine_id, dir.path(), None).unwrap();
        assert!(run3.succeeded);
    }
}
