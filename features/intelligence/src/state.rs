//! State machine, async background workers, and host bridge for OpenCode Intelligence Studio
//! (`Cordis` microkernel + `CoW Worlds` + `Trace-to-WASM JIT`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use opencode_cordis::{
    BuiltinHookKind, CordisRuntime, CreatorPluginSpec, HookRule, InterceptAction,
    InterceptContext, InterceptOutcome,
};
use opencode_jit::{
    CompiledRoutine, JitEngine, JitExecutionOutcome, ObservedStep, WorkflowStep,
    InvariantKind, InvariantSpec,
};
use opencode_kernel::{AppEnv, AppFeedback, AppOverlays};
use opencode_world::{
    BranchSpec, RaceOutcome, RecordedToolStep, ReplayOutcome, StagedMutation, WorldEngine,
};
use rune::{TextEdit, Tx};

pub const OVERLAY_ID: &str = "intelligence.studio";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveTab {
    #[default]
    Cordis,
    Worlds,
    Jit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CreatorRuleKind {
    #[default]
    AppendHint,
    PrependGuard,
    DenyMatch,
    RedirectRoute,
}

impl CreatorRuleKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AppendHint => "Append Hint",
            Self::PrependGuard => "Prepend Guard",
            Self::DenyMatch => "Deny Block",
            Self::RedirectRoute => "Redirect Route",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::AppendHint => Self::PrependGuard,
            Self::PrependGuard => Self::DenyMatch,
            Self::DenyMatch => Self::RedirectRoute,
            Self::RedirectRoute => Self::AppendHint,
        }
    }
}

pub enum AsyncOutcome {
    WorldCaptured {
        label: String,
    },
    RaceFinished {
        outcome: Result<RaceOutcome, String>,
    },
    JitFinished {
        outcome: Result<JitExecutionOutcome, String>,
    },
}

/// Complete persistent + interactive studio state stored inside an `opencode_kernel::Slot`.
pub struct IntelligenceState {
    pub open: bool,
    pub tab: ActiveTab,
    pub busy: bool,
    pub busy_label: String,

    // Cordis Microkernel + Creator Mode
    pub cordis: CordisRuntime,
    pub creator_id: TextEdit,
    pub creator_match: TextEdit,
    pub creator_text: TextEdit,
    pub creator_stage: BuiltinHookKind,
    pub creator_action: CreatorRuleKind,

    // Copy-on-Write Worlds + Time-Travel
    pub world_dir: Option<PathBuf>,
    pub world: Option<WorldEngine>,
    pub selected_world_id: Option<String>,
    pub replay_hint: TextEdit,
    pub replay_cmd: TextEdit,
    pub staging_url: TextEdit,
    pub staging_body: TextEdit,
    pub last_race: Option<RaceOutcome>,
    pub last_replay: Option<ReplayOutcome>,
    pub last_committed_mutations: Vec<StagedMutation>,

    // Trace-to-WASM JIT
    pub jit_dir: Option<PathBuf>,
    pub jit: Option<JitEngine>,
    pub selected_routine_id: Option<String>,
    pub jit_title: TextEdit,
    pub jit_cmd: TextEdit,
    pub last_jit_run: Option<JitExecutionOutcome>,

    pub status_line: String,
    rx: Receiver<AsyncOutcome>,
    tx_chan: Sender<AsyncOutcome>,
}

impl Default for IntelligenceState {
    fn default() -> Self {
        let (tx_chan, rx) = channel();
        let data_root = data_base_dir();
        let cordis = CordisRuntime::new(Some(data_root.join("cordis-plugins")));
        let jit_dir = data_root.join("jit");
        let jit = JitEngine::open(jit_dir.clone(), true).ok();
        let selected_routine_id = jit
            .as_ref()
            .and_then(|j| j.routines().first().map(|r| r.routine_id.clone()));

        Self {
            open: false,
            tab: ActiveTab::Cordis,
            busy: false,
            busy_label: String::new(),
            cordis,
            creator_id: TextEdit::new("safe-arm64"),
            creator_match: TextEdit::new(""),
            creator_text: TextEdit::new("[Creator Hook: target native Android ARM64]"),
            creator_stage: BuiltinHookKind::BeforePrompt,
            creator_action: CreatorRuleKind::AppendHint,
            world_dir: None,
            world: None,
            selected_world_id: None,
            replay_hint: TextEdit::new("Adjusted strategy after inspecting tool output"),
            replay_cmd: TextEdit::new("ls -la"),
            staging_url: TextEdit::new("mock://api.example.com/v1/deploy"),
            staging_body: TextEdit::new("{\"target\":\"arm64\",\"canary\":true}"),
            last_race: None,
            last_replay: None,
            last_committed_mutations: Vec::new(),
            jit_dir: Some(jit_dir),
            jit,
            selected_routine_id,
            jit_title: TextEdit::new("Fast Sanity Check"),
            jit_cmd: TextEdit::new("pwd && uname -m"),
            last_jit_run: None,
            status_line: "Cordis Microkernel + CoW Worlds + WASM JIT ready".into(),
            rx,
            tx_chan,
        }
    }
}

impl IntelligenceState {
    /// Ensures [`WorldEngine`] and [`JitEngine`] are bound to the current project directory.
    pub fn ensure_bound(&mut self, workspace: &Path, db_candidates: &[(&str, PathBuf)]) {
        let target = if workspace.as_os_str().is_empty() || !workspace.is_dir() {
            data_base_dir().join("default-world")
        } else {
            workspace.to_path_buf()
        };
        let needs_rebind = self.world_dir.as_deref() != Some(target.as_path()) || self.world.is_none();
        if needs_rebind {
            let _ = std::fs::create_dir_all(&target);
            if let Ok(mut eng) = WorldEngine::open(target.clone(), true) {
                for (label, dbp) in db_candidates {
                    eng.add_watched_db(*label, dbp.clone());
                }
                if eng.head_id().is_none() {
                    let _ = eng.capture_step("boot", "Initial CoW world baseline", "baseline", Vec::new());
                }
                self.selected_world_id = eng.head_id().map(str::to_owned);
                self.world = Some(eng);
                self.world_dir = Some(target);
            }
        }
    }
}

/// Object-safe host boundary linking `features/intelligence` to `App`.
pub trait IntelligenceHost: AppEnv + AppFeedback + AppOverlays {
    fn intel(&self) -> &IntelligenceState;
    fn intel_mut(&mut self) -> &mut IntelligenceState;
    /// Active project or draft directory.
    fn intel_workspace_dir(&self) -> String;
    /// Optional watched DB files inside app state (`drafts.sqlite`, etc.).
    fn intel_watched_dbs(&self) -> Vec<(String, PathBuf)> {
        Vec::new()
    }
    /// Prepares composer for a prompt handback (e.g. from WASM DeoptFrame or Time-Travel hint).
    fn intel_prefill_composer(&mut self, prompt_text: &str, tx: &mut Tx) {
        let _ = (prompt_text, tx);
    }
    fn before_intel_dialog_open(&mut self) {}
}

pub fn active_world_dir(host: &dyn IntelligenceHost) -> PathBuf {
    let raw = host.intel_workspace_dir();
    let p = PathBuf::from(raw);
    if !p.as_os_str().is_empty() && p.is_dir() {
        p
    } else {
        data_base_dir().join("default-world")
    }
}

pub fn bootstrap(host: &mut dyn IntelligenceHost) {
    let dir = active_world_dir(host);
    let dbs = host.intel_watched_dbs();
    let refs: Vec<(&str, PathBuf)> = dbs.iter().map(|(l, p)| (l.as_str(), p.clone())).collect();
    host.intel_mut().ensure_bound(&dir, &refs);
}

pub fn open_dialog(host: &mut dyn IntelligenceHost, tab: ActiveTab, tx: &mut Tx) {
    host.before_intel_dialog_open();
    bootstrap(host);
    let was_open = host.intel().open;
    {
        let st = host.intel_mut();
        st.tab = tab;
        st.open = true;
    }
    if !was_open {
        host.on_overlay_opened(OVERLAY_ID, None);
    }
    tx.instant();
}

pub fn close_dialog(host: &mut dyn IntelligenceHost, tx: &mut Tx) {
    if host.intel().open {
        host.intel_mut().open = false;
        host.on_overlay_closed(OVERLAY_ID);
        tx.instant();
    }
}

/// Evaluates all active Cordis plugins on prompt submission (`BeforePrompt`).
pub fn intercept_prompt(host: &mut dyn IntelligenceHost, session_id: &str, text: &str) -> InterceptOutcome {
    let ctx = InterceptContext {
        stage: Some(BuiltinHookKind::BeforePrompt),
        session_id: session_id.to_owned(),
        target: "active_session".into(),
        text: text.to_owned(),
        payload: serde_json::json!({ "workspace": host.intel_workspace_dir() }),
    };
    host.intel_mut().cordis.intercept(BuiltinHookKind::BeforePrompt, &ctx)
}

pub fn toggle_cordis_plugin(host: &mut dyn IntelligenceHost, id: &str, enabled: bool) {
    let res = host.intel_mut().cordis.set_enabled(id, enabled);
    match res {
        Ok(true) => {
            host.intel_mut().status_line = format!(
                "Cordis {}: reconciled {} disposables",
                if enabled { format!("enabled {id}") } else { format!("disposed {id}") },
                host.intel().cordis.total_disposables()
            );
        }
        Ok(false) => {}
        Err(e) => host.toast_fail("Cordis DAG error".into(), e.to_string()),
    }
}

pub fn unload_cordis_plugin(host: &mut dyn IntelligenceHost, id: &str) {
    match host.intel_mut().cordis.unload_plugin(id) {
        Ok(true) => {
            host.intel_mut().status_line = format!("Temporal LIFO unload complete for {id}");
        }
        Ok(false) => {}
        Err(e) => host.toast_fail("Cordis unload error".into(), e.to_string()),
    }
}

pub fn create_creator_template(host: &mut dyn IntelligenceHost, template: &str) {
    match host.intel_mut().cordis.create_template_plugin(template) {
        Ok(id) => {
            host.intel_mut().status_line = format!("Creator Mode hot-loaded `{id}`");
            host.toast_succeed("Creator Mode".into(), format!("Hot-loaded plugin `{id}`"));
        }
        Err(e) => host.toast_fail("Creator Mode failed".into(), e.to_string()),
    }
}

pub fn create_creator_extension(host: &mut dyn IntelligenceHost) {
    let st = host.intel_mut();
    let raw_id = st.creator_id.text.trim().to_owned();
    let id = if raw_id.is_empty() {
        "creator.custom".to_owned()
    } else if raw_id.starts_with("creator.") {
        raw_id
    } else {
        format!("creator.{raw_id}")
    };
    let match_contains = st.creator_match.text.clone();
    let text_val = st.creator_text.text.clone();
    let stage = st.creator_stage;
    let action = match st.creator_action {
        CreatorRuleKind::AppendHint => InterceptAction::AppendText { suffix: text_val },
        CreatorRuleKind::PrependGuard => InterceptAction::PrependText { prefix: text_val },
        CreatorRuleKind::DenyMatch => InterceptAction::Deny {
            reason: if text_val.is_empty() { "Blocked by Creator Mode plugin".into() } else { text_val },
        },
        CreatorRuleKind::RedirectRoute => InterceptAction::RedirectRoute { to: text_val },
    };
    let spec = CreatorPluginSpec {
        id: id.clone(),
        title: format!("Creator: {id}"),
        version: "0.1.0".into(),
        description: format!("Live Creator Mode hook on {}", stage.label()),
        enabled: true,
        priority: 55,
        provides: vec![format!("ext.{id}")],
        requires: vec!["agent.loop".into()],
        optional_requires: vec![],
        rules: vec![HookRule {
            id: format!("rule-{}", stage.label()),
            stage,
            match_contains,
            action,
        }],
        commands: vec![],
    };
    match st.cordis.create_creator_plugin(spec) {
        Ok(()) => {
            st.status_line = format!("Creator Mode compiled & activated `{id}`");
            host.toast_succeed("Creator Plugin Active".into(), id);
        }
        Err(e) => host.toast_fail("Creator Mode error".into(), e.to_string()),
    }
}

pub fn capture_step_now(host: &mut dyn IntelligenceHost, session_id: &str, label: &str, tool_outputs: Vec<RecordedToolStep>) {
    bootstrap(host);
    let st = host.intel_mut();
    let Some(world) = st.world.as_mut() else { return };
    match world.capture_step(session_id, label, "turn_step", tool_outputs) {
        Ok(node) => {
            st.selected_world_id = Some(node.id.clone());
            st.status_line = format!("Captured CoW Step #{} ({})", node.step_index, node.id);
        }
        Err(e) => st.status_line = format!("World snapshot skipped: {e}"),
    }
}

/// Captures a 2PC outbound mutation right into the staging proxy for live demonstration/tooling.
pub fn stage_demo_or_api_mutation(host: &mut dyn IntelligenceHost) {
    bootstrap(host);
    let st = host.intel_mut();
    let url = st.staging_url.text.trim().to_owned();
    let body = st.staging_body.text.clone();
    if let Some(world) = &st.world
        && let Some(proxy) = world.proxy()
    {
        let wid = world.head_id().unwrap_or("w-1").to_owned();
        let staged = proxy.stage_mutation(wid.clone(), "POST", url, vec![], body);
        st.status_line = format!("2PC Buffered POST #{} on world {wid} (not flushed upstream yet)", staged.id);
    }
}

pub fn commit_staged_api_calls(host: &mut dyn IntelligenceHost) {
    bootstrap(host);
    let st = host.intel_mut();
    if let Some(world) = &st.world
        && let Some(proxy) = world.proxy()
    {
        let wid = st.selected_world_id.clone().or_else(|| world.head_id().map(str::to_owned)).unwrap_or_default();
        let flushed = proxy.commit_world(&wid);
        let n = flushed.len();
        st.last_committed_mutations = flushed;
        st.status_line = format!("2PC Phase-2 committed {n} staged call(s) on {wid}");
    }
}

pub fn rollback_staged_api_calls(host: &mut dyn IntelligenceHost) {
    bootstrap(host);
    let st = host.intel_mut();
    if let Some(world) = &st.world
        && let Some(proxy) = world.proxy()
    {
        let wid = st.selected_world_id.clone().or_else(|| world.head_id().map(str::to_owned)).unwrap_or_default();
        let dropped = proxy.rollback_world(&wid);
        st.status_line = format!("Rolled back {dropped} staged mutation(s) on {wid}");
    }
}

/// Runs a 4-way speculative parallel world race off the UI thread, promoting the winning clone
/// atomically and vaporizing the 3 losing clones cleanly.
pub fn fork_four_worlds(host: &mut dyn IntelligenceHost, custom_verify: Option<&str>) {
    bootstrap(host);
    let custom_cmd = custom_verify.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let session_id = host.active_session_id().unwrap_or("local").to_owned();
    let dir = active_world_dir(host);
    let dbs = host.intel_watched_dbs();
    let waker = host.waker();

    let st = host.intel_mut();
    if st.busy {
        return;
    }
    st.busy = true;
    st.busy_label = "Forking 4 CoW worlds concurrently...".into();
    st.status_line = st.busy_label.clone();
    let tx_chan = st.tx_chan.clone();

    let _ = rune::task::spawn("world-fork-4", move || {
        let res = (|| -> Result<RaceOutcome, String> {
            let mut eng = WorldEngine::open(dir, true).map_err(|e| e.to_string())?;
            for (l, p) in dbs {
                eng.add_watched_db(l, p);
            }
            if let Some(proxy) = eng.proxy() {
                let wid = eng.head_id().unwrap_or("w-1");
                proxy.stage_mutation(format!("{wid}-branch-0"), "POST", "mock://api/deploy/branch-0", vec![], "{\"branch\":0}");
                proxy.stage_mutation(format!("{wid}-branch-1"), "POST", "mock://api/deploy/branch-1", vec![], "{\"branch\":1}");
            }
            let strategies = match custom_cmd {
                Some(verify) => vec![
                    BranchSpec { name: "Clone A: Direct Verify".into(), strategy_hint: "Direct verification".into(), command: "true".into(), verify_command: verify.clone() },
                    BranchSpec { name: "Clone B: Shell Strict".into(), strategy_hint: "Strict check".into(), command: "set -eu".into(), verify_command: verify.clone() },
                    BranchSpec { name: "Clone C: Env Clean".into(), strategy_hint: "Clean environment".into(), command: "true".into(), verify_command: verify },
                    BranchSpec { name: "Clone D: Intentional Guard Fail".into(), strategy_hint: "Negative control".into(), command: "false".into(), verify_command: "false".into() },
                ],
                None => Vec::new(),
            };
            eng.speculative_fork_and_race(&session_id, strategies, true)
                .map_err(|e| e.to_string())
        })();
        let _ = tx_chan.send(AsyncOutcome::RaceFinished { outcome: res });
        if let Some(w) = waker {
            w();
        }
    });
}

pub fn scrub_to_selected_world(host: &mut dyn IntelligenceHost, world_id: &str) {
    bootstrap(host);
    let st = host.intel_mut();
    let Some(world) = st.world.as_mut() else { return };
    match world.scrub_to_step(world_id) {
        Ok(node) => {
            st.selected_world_id = Some(node.id.clone());
            st.status_line = format!(
                "Time-traveled to Step #{} ({}) — {} files, {} DBs restored",
                node.step_index,
                node.id,
                node.manifest.entries.len(),
                node.db_checkpoints.len()
            );
            host.toast_succeed("Time-Travel Restored".into(), format!("World rewound to {}", node.id));
        }
        Err(e) => host.toast_fail("Scrub failed".into(), e.to_string()),
    }
}

pub fn replay_from_selected_world(host: &mut dyn IntelligenceHost) {
    bootstrap(host);
    let st = host.intel_mut();
    let hint = st.replay_hint.text.clone();
    let cmd = st.replay_cmd.text.clone();
    let target_id = st
        .selected_world_id
        .clone()
        .or_else(|| st.world.as_ref().and_then(|w| w.head_id().map(str::to_owned)));
    let Some(world_id) = target_id else {
        return;
    };
    let Some(world) = st.world.as_mut() else { return };
    match world.edit_step_and_replay(&world_id, None, None, Some(hint), Some(&cmd)) {
        Ok(outcome) => {
            st.selected_world_id = Some(outcome.new_world_id.clone());
            st.status_line = format!(
                "Branched replay {} -> {} (exit {}, {} files restored)",
                outcome.from_world_id, outcome.new_world_id, outcome.exit_code, outcome.restored_files
            );
            st.last_replay = Some(outcome);
        }
        Err(e) => host.toast_fail("Replay failed".into(), e.to_string()),
    }
}

pub fn capture_and_distill_custom(host: &mut dyn IntelligenceHost) {
    bootstrap(host);
    let dir = active_world_dir(host);
    let st = host.intel_mut();
    let title = st.jit_title.text.trim().to_owned();
    let cmd = st.jit_cmd.text.trim().to_owned();
    if cmd.is_empty() {
        return;
    }
    let Some(jit) = st.jit.as_mut() else { return };
    let steps = vec![ObservedStep {
        tool: "bash".into(),
        command_or_args: cmd,
        exit_code: 0,
        output: "ok".into(),
        est_tokens: 1850,
    }];
    match jit.record_trace(
        if title.is_empty() { "Custom JIT Workflow" } else { &title },
        &dir.to_string_lossy(),
        &steps,
        BTreeMap::new(),
        1,
    ) {
        Ok((sig, compiled)) => {
            if let Some(r) = compiled {
                st.selected_routine_id = Some(r.routine_id.clone());
                st.status_line = format!("Distilled `{}` -> {} ({} bytes .wasm)", sig.title, r.routine_id, r.wasm_bytes_len);
                host.toast_succeed("WASM JIT Compiled".into(), format!("{} ({} bytes)", r.routine_id, r.wasm_bytes_len));
            }
        }
        Err(e) => host.toast_fail("JIT Compile error".into(), e.to_string()),
    }
}

pub fn compile_selected_trace(host: &mut dyn IntelligenceHost, sig_id: &str) {
    let st = host.intel_mut();
    let Some(jit) = st.jit.as_mut() else { return };
    match jit.compile_signature(sig_id) {
        Ok(r) => {
            st.selected_routine_id = Some(r.routine_id.clone());
            st.status_line = format!("Compiled {} v{} ({} bytes .wasm)", r.routine_id, r.version, r.wasm_bytes_len);
        }
        Err(e) => host.toast_fail("WASM compile failed".into(), e.to_string()),
    }
}

/// Runs the selected `.wasm` workflow cleanly via `wasmi` with 0 LLM tokens!
pub fn run_compiled_wasm(host: &mut dyn IntelligenceHost, routine_id: &str, force_deopt_probe: bool) {
    bootstrap(host);
    let dir = active_world_dir(host);
    let waker = host.waker();
    let rid = routine_id.to_owned();

    let st = host.intel_mut();
    if st.busy {
        return;
    }
    let Some(jit_dir) = st.jit_dir.clone() else { return };
    if force_deopt_probe && let Some(jit) = st.jit.as_mut() {
        let _ = jit.recompile_after_deopt(
            &rid,
            vec![WorkflowStep {
                name: "schema_guard".into(),
                tool: "bash".into(),
                template: "echo '{\"unexpected\":true}'".into(),
                invariant: InvariantSpec {
                    kind: InvariantKind::JsonHasKey,
                    operand: "expected_v2_field".into(),
                },
            }],
        );
    }

    st.busy = true;
    st.busy_label = format!("Executing {rid}.wasm via wasmi (0 tokens)...");
    st.status_line = st.busy_label.clone();
    let tx_chan = st.tx_chan.clone();

    let _ = rune::task::spawn("jit-wasm-run", move || {
        let res = (|| -> Result<JitExecutionOutcome, String> {
            let mut jit = JitEngine::open(jit_dir, false).map_err(|e| e.to_string())?;
            jit.execute_routine(&rid, &dir, None).map_err(|e| e.to_string())
        })();
        let _ = tx_chan.send(AsyncOutcome::JitFinished { outcome: res });
        if let Some(w) = waker {
            w();
        }
    });
}

pub fn send_deopt_to_composer(host: &mut dyn IntelligenceHost, tx: &mut Tx) {
    let prompt = host
        .intel()
        .last_jit_run
        .as_ref()
        .and_then(|r| r.deopt.as_ref())
        .map(|d| d.llm_recovery_prompt.clone());
    if let Some(text) = prompt {
        close_dialog(host, tx);
        host.intel_prefill_composer(&text, tx);
        host.toast_say("De-optimized to LLM".into(), "Loaded failing step context into composer".into());
    }
}

/// Records an observed shell command into JIT profiler cleanly so recurring workflows distill!
pub fn profile_shell_observation(host: &mut dyn IntelligenceHost, cmd: &str, exit_code: i32, output: &str) {
    let dir = active_world_dir(host);
    let st = host.intel_mut();
    let Some(jit) = st.jit.as_mut() else { return };
    let title = format!("Shell: {}", cmd.chars().take(32).collect::<String>());
    let step = ObservedStep {
        tool: "bash".into(),
        command_or_args: cmd.to_owned(),
        exit_code,
        output: output.to_owned(),
        est_tokens: 1400,
    };
    if let Ok((sig, compiled)) = jit.record_trace(&title, &dir.to_string_lossy(), &[step], BTreeMap::new(), 2)
        && let Some(r) = compiled
    {
        st.selected_routine_id = Some(r.routine_id.clone());
        st.status_line = format!("Auto-distilled '{}' (seen {}x) -> {} .wasm", sig.title, sig.seen_count, r.routine_id);
    }
}

pub fn poll_async(host: &mut dyn IntelligenceHost, _tx: &mut Tx) -> bool {
    let mut events = Vec::new();
    {
        let st = host.intel();
        while let Ok(ev) = st.rx.try_recv() {
            events.push(ev);
        }
    }
    if events.is_empty() {
        return false;
    }
    for ev in events {
        let st = host.intel_mut();
        st.busy = false;
        st.busy_label.clear();
        match ev {
            AsyncOutcome::WorldCaptured { label } => {
                st.status_line = label;
            }
            AsyncOutcome::RaceFinished { outcome } => {
                if let Some(dir) = st.world_dir.clone()
                    && let Ok(reloaded) = WorldEngine::open(dir, true)
                {
                    st.selected_world_id = reloaded.head_id().map(str::to_owned);
                    st.world = Some(reloaded);
                }
                match outcome {
                    Ok(race) => {
                        let win = race.winning_branch_name.as_deref().unwrap_or("none passed");
                        st.status_line = format!(
                            "4-Way Race complete: winner `{win}`, vaporized {} losing clone(s), flushed {} 2PC API call(s)",
                            race.vaporized_clones,
                            race.flushed_mutations.len()
                        );
                        st.last_race = Some(race);
                    }
                    Err(e) => {
                        st.status_line = format!("Race error: {e}");
                    }
                }
            }
            AsyncOutcome::JitFinished { outcome } => {
                if let Some(dir) = st.jit_dir.clone()
                    && let Ok(reloaded) = JitEngine::open(dir, false)
                {
                    st.jit = Some(reloaded);
                }
                match outcome {
                    Ok(run) => {
                        if let Some(d) = &run.deopt {
                            st.status_line = format!(
                                "DEOPT TRAP at step #{}: {} (LLM recovery ready)",
                                d.failed_step_idx, d.reason
                            );
                        } else {
                            st.status_line = format!(
                                "WASM JIT `{}` succeeded in {} us — 0 LLM tokens used (saved ~{})",
                                run.routine_id, run.duration_us, run.tokens_saved
                            );
                        }
                        st.last_jit_run = Some(run);
                    }
                    Err(e) => {
                        st.status_line = format!("WASM JIT error: {e}");
                    }
                }
            }
        }
    }
    true
}

pub fn selected_routine(state: &IntelligenceState) -> Option<&CompiledRoutine> {
    let jit = state.jit.as_ref()?;
    state
        .selected_routine_id
        .as_deref()
        .and_then(|id| jit.routine(id))
        .or_else(|| jit.routines().first().copied())
}

fn data_base_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("opencode");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(home).join(".local/share/opencode");
    }
    std::env::temp_dir().join("opencode-intel")
}
