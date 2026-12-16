//! Desktop host adapter for `opencode-feature-intelligence`
//! (`Cordis + Creator Mode`, `CoW Transactional Worlds`, and `Trace-to-WASM JIT`).

pub use opencode_feature_intelligence::*;

use std::path::PathBuf;

use opencode_cordis::CreatorPluginSpec;
use opencode_jit::WorkspaceToolRunner;
use opencode_kernel::{CommandEntry, Feature, KernelBuilder, OverlayRegistration, Slot};
use opencode_kit::client_mcp::{McpCall, McpResult, McpTool};
use opencode_world::{RecordedToolStep, WorldEngine};
use rune::Tx;
use serde_json::json;
use session_view::pickers::PickerHost;

use crate::App;

pub const OVERLAY_ID: &str = "intelligence.studio";
pub(crate) static INTEL: Slot<IntelligenceState> = Slot::new();

impl IntelligenceHost for App {
    fn intel(&self) -> &IntelligenceState {
        self.kernel.slots.get(&INTEL)
    }

    fn intel_mut(&mut self) -> &mut IntelligenceState {
        self.kernel.slots.get_mut(&INTEL)
    }

    fn intel_workspace_dir(&self) -> String {
        match &*self.route {
            crate::Route::Session { id, .. } => self
                .session(id)
                .map(|s| s.directory.clone())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| self.draft_dir().to_owned()),
            _ => {
                let d = self.draft_dir();
                if d.is_empty() {
                    std::env::var("OPENCODE_ANDROID_PROJECTS_DIR")
                        .or_else(|_| std::env::var("HOME"))
                        .unwrap_or_else(|_| ".".to_owned())
                } else {
                    d.to_owned()
                }
            }
        }
    }

    fn intel_watched_dbs(&self) -> Vec<(String, PathBuf)> {
        let mut dbs = Vec::new();
        if let Some(dir) = crate::dirs::data() {
            for name in ["opencode.sqlite", "drafts.sqlite"] {
                let p = dir.join(name);
                if p.is_file() {
                    dbs.push((name.to_owned(), p));
                }
            }
        }
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            let cli_db = PathBuf::from(data_home).join("opencode/opencode-android-termux.db");
            if cli_db.is_file() {
                dbs.push(("cli-server.db".to_owned(), cli_db));
            }
        }
        dbs
    }

    fn intel_prefill_composer(&mut self, prompt_text: &str, tx: &mut Tx) {
        self.composer.clear();
        self.composer.insert(prompt_text);
        self.composer.mark_edited();
        self.composer.focused = true;
        tx.instant();
    }

    fn before_intel_dialog_open(&mut self) {
        self.close_picker(false);
        self.composer.focused = false;
    }
}

/// Evaluates Cordis `BeforePrompt` hooks cleanly before dispatching a user turn.
pub(crate) fn on_before_prompt(app: &mut App, session_id: &str, text: &str) -> Result<String, String> {
    bootstrap(app);
    let outcome = opencode_feature_intelligence::state::intercept_prompt(app, session_id, text);
    if !outcome.allowed {
        return Err(outcome.deny_reason.unwrap_or_else(|| "Blocked by Cordis plugin".into()));
    }
    Ok(outcome.text)
}

/// Captures a Copy-on-Write step snapshot after a turn is submitted (bounded fast-path).
pub(crate) fn on_turn_step(app: &mut App, session_id: &str, prompt_text: &str) {
    let dir = opencode_feature_intelligence::active_world_dir(app);
    // Avoid blocking UI on giant root folders with thousands of entries; user can always force snapshot in Worlds studio.
    let small_workspace = std::fs::read_dir(&dir)
        .map(|it| it.take(400).count() < 400)
        .unwrap_or(false);
    if !small_workspace {
        return;
    }
    let summary: String = prompt_text.chars().take(48).collect();
    let tools = vec![RecordedToolStep {
        tool: "user_turn".into(),
        command_or_args: summary.clone(),
        exit_code: 0,
        output: prompt_text.chars().take(240).collect(),
    }];
    capture_step_now(app, session_id, &format!("Turn: {summary}"), tools);
}

/// Profiles shell mode executions so recurring workflows compile down to WASM automatically.
pub(crate) fn on_shell_command(app: &mut App, command: &str) {
    opencode_feature_intelligence::state::profile_shell_observation(app, command, 0, "shell queued");
}

impl App {
    pub fn open_intelligence_tab(&mut self, tab: ActiveTab, tx: &mut Tx) {
        open_dialog(self, tab, tx);
    }

    pub fn open_cordis(&mut self, tx: &mut Tx) {
        open_dialog(self, ActiveTab::Cordis, tx);
    }

    pub fn open_worlds(&mut self, tx: &mut Tx) {
        open_dialog(self, ActiveTab::Worlds, tx);
    }

    pub fn open_jit(&mut self, tx: &mut Tx) {
        open_dialog(self, ActiveTab::Jit, tx);
    }

    pub fn fork_worlds_now(&mut self, tx: &mut Tx) {
        open_dialog(self, ActiveTab::Worlds, tx);
        fork_four_worlds(self, None);
    }
}

/// Additional native MCP tools registered alongside Luau plugin MCP tools.
pub fn mcp_tools() -> Vec<McpTool> {
    vec![
        McpTool::new(
            "cordis_status",
            "Inspect active Cordis microkernel plugins, capability DAG, and temporal LIFO disposables.",
            json!({ "type": "object", "properties": {}, "required": [] }),
        ),
        McpTool::new(
            "cordis_create_plugin",
            "Live Creator Mode: create and hot-load a new Cordis interceptor plugin JSON spec.",
            json!({
                "type": "object",
                "properties": {
                    "spec": { "type": "object", "description": "CreatorPluginSpec object" }
                },
                "required": ["spec"]
            }),
        ),
        McpTool::new(
            "world_fork_race",
            "Fork 4 Copy-on-Write world clones concurrently, race strategies, commit the winner + 2PC API mutations, and vaporize losers.",
            json!({
                "type": "object",
                "properties": {
                    "verify_command": { "type": "string", "description": "Optional verification command for branches" }
                },
                "required": []
            }),
        ),
        McpTool::new(
            "world_time_travel",
            "Rewind Copy-on-Write workspace & DB checkpoints back to world_id and optionally replay command.",
            json!({
                "type": "object",
                "properties": {
                    "world_id": { "type": "string" },
                    "hint": { "type": "string" },
                    "replay_command": { "type": "string" }
                },
                "required": ["world_id"]
            }),
        ),
        McpTool::new(
            "jit_distill_run",
            "Compile or execute a deterministic WASM workflow routine cleanly via wasmi with zero LLM tokens.",
            json!({
                "type": "object",
                "properties": {
                    "routine_id": { "type": "string" }
                },
                "required": []
            }),
        ),
    ]
}

/// Dispatches native Intelligence MCP tools when named in `call.name`. Returns `Some(call)` otherwise.
pub fn dispatch_mcp_call(app: &mut App, session_id: &str, call: McpCall, _tx: &mut Tx) -> Option<McpCall> {
    match call.name.as_str() {
        "cordis_status" => {
            let sum = app.intel().cordis.summary_json();
            call.respond(McpResult::text(serde_json::to_string_pretty(&sum).unwrap_or_default()));
            None
        }
        "cordis_create_plugin" => {
            let parsed: Result<CreatorPluginSpec, _> = serde_json::from_value(call.arguments["spec"].clone());
            match parsed {
                Ok(spec) => match app.intel_mut().cordis.create_creator_plugin(spec) {
                    Ok(()) => call.respond(McpResult::text("Creator Mode plugin activated")),
                    Err(e) => call.respond(McpResult::error(e.to_string())),
                },
                Err(e) => call.respond(McpResult::error(format!("Invalid CreatorPluginSpec: {e}"))),
            }
            None
        }
        "world_fork_race" => {
            let verify = call.arguments["verify_command"].as_str().map(str::to_owned);
            let dir = active_world_dir(app);
            let res = WorldEngine::open(dir, true).and_then(|mut eng| {
                let specs = verify.map(|v| vec![
                    opencode_world::BranchSpec { name: "Clone 1".into(), strategy_hint: "verify".into(), command: "true".into(), verify_command: v.clone() },
                    opencode_world::BranchSpec { name: "Clone 2".into(), strategy_hint: "strict".into(), command: "set -eu".into(), verify_command: v.clone() },
                    opencode_world::BranchSpec { name: "Clone 3".into(), strategy_hint: "clean".into(), command: "true".into(), verify_command: v },
                    opencode_world::BranchSpec { name: "Clone 4 (Control Fail)".into(), strategy_hint: "control".into(), command: "false".into(), verify_command: "false".into() },
                ]).unwrap_or_default();
                eng.speculative_fork_and_race(session_id, specs, true)
            });
            match res {
                Ok(out) => call.respond(McpResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())),
                Err(e) => call.respond(McpResult::error(e.to_string())),
            }
            None
        }
        "world_time_travel" => {
            bootstrap(app);
            let wid = call.arguments["world_id"].as_str().unwrap_or("");
            let hint = call.arguments["hint"].as_str().map(str::to_owned);
            let cmd = call.arguments["replay_command"].as_str();
            let res = match app.intel_mut().world.as_mut() {
                Some(w) => w.edit_step_and_replay(wid, None, None, hint, cmd),
                None => Err(opencode_world::WorldError::UnknownWorld(wid.to_owned())),
            };
            match res {
                Ok(rep) => call.respond(McpResult::text(serde_json::to_string_pretty(&rep).unwrap_or_default())),
                Err(e) => call.respond(McpResult::error(e.to_string())),
            }
            None
        }
        "jit_distill_run" => {
            bootstrap(app);
            let dir = active_world_dir(app);
            let rid = call.arguments["routine_id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| app.intel().jit.as_ref().and_then(|j| j.routines().first().map(|r| r.routine_id.clone())));
            let Some(rid) = rid else {
                call.respond(McpResult::error("No compiled .wasm workflow routine available"));
                return None;
            };
            let res = match app.intel_mut().jit.as_mut() {
                Some(j) => {
                    j.set_runner(std::sync::Arc::new(WorkspaceToolRunner));
                    j.execute_routine(&rid, &dir, None)
                }
                None => Err(opencode_jit::JitError::UnknownRoutine(rid)),
            };
            match res {
                Ok(out) => call.respond(McpResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())),
                Err(e) => call.respond(McpResult::error(e.to_string())),
            }
            None
        }
        _ => Some(call),
    }
}

/// Kernel feature registering slots, slash commands, overlay dialog, and background poll.
pub struct IntelligenceFeature;

impl Feature<App> for IntelligenceFeature {
    fn id(&self) -> &'static str {
        "feature.intelligence"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&INTEL);
        builder.add_command(
            CommandEntry::<App>::new(
                "cordis.inspector",
                "Cordis Microkernel",
                crate::commands::order::CORDIS,
                |s, tx| s.open_cordis(tx),
            )
            .slash("cordis"),
        );
        builder.add_command(
            CommandEntry::<App>::new(
                "cordis.creator",
                "Creator Mode (Live Plugin Author)",
                crate::commands::order::CREATOR_MODE,
                |s, tx| s.open_cordis(tx),
            )
            .slash("creator"),
        );
        builder.add_command(
            CommandEntry::<App>::new(
                "worlds.studio",
                "CoW Transactional Worlds & Time-Travel",
                crate::commands::order::WORLDS,
                |s, tx| s.open_worlds(tx),
            )
            .slash("worlds"),
        );
        builder.add_command(
            CommandEntry::<App>::new(
                "worlds.fork4",
                "Fork 4 Speculative Worlds Race",
                crate::commands::order::FORK_WORLDS,
                |s, tx| s.fork_worlds_now(tx),
            )
            .slash("fork-worlds"),
        );
        builder.add_command(
            CommandEntry::<App>::new(
                "jit.wasm",
                "Trace-to-WASM JIT Compiler",
                crate::commands::order::JIT_WASM,
                |s, tx| s.open_jit(tx),
            )
            .slash("jit"),
        );
        builder.register_overlay(
            OverlayRegistration::<App>::new(OVERLAY_ID)
                .with_render(crate::overlays::layer::DIALOG, |s, cx| {
                    let p = crate::palette::pal(s.dark(cx));
                    layer(s, p, cx)
                })
                .with_key(|s, ev, tx| view::handle_key(s, ev, tx))
                .with_dismiss(|s, tx| close_dialog(s, tx)),
        );
        builder.schedule(crate::tick::stage::REACT_STATUS, "intelligence.poll", |s, _, tx| {
            poll_async(s, tx)
        });
    }
}
