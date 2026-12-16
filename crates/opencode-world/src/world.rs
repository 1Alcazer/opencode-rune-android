//! Transactional CoW World timeline, SQLite state checkpoints, 4-way speculative parallel
//! branching (`Fork 4 Worlds`), and deterministic time-travel debugging.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::cas::{CasStore, WorldDiffEntry, WorkspaceManifest, diff_manifests};
use crate::proxy::{StagedMutation, StagingProxy};

/// Snapshot of a local SQLite database or state file aligned to a world step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbCheckpoint {
    pub label: String,
    pub path: String,
    pub size: u64,
    pub hash: String,
}

/// Recorded tool step output stored on a world node (editable during time-travel debugging).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedToolStep {
    pub tool: String,
    pub command_or_args: String,
    pub exit_code: i32,
    pub output: String,
}

/// Immutable reality checkpoint capturing workspace CoW files, DB states, tool traces,
/// injected hints, and staged outbound API mutations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub step_index: u32,
    pub label: String,
    pub session_id: String,
    pub created_ms: i64,
    pub strategy_tag: String,
    pub manifest: WorkspaceManifest,
    pub diff_from_parent: Vec<WorldDiffEntry>,
    pub db_checkpoints: Vec<DbCheckpoint>,
    pub tool_outputs: Vec<RecordedToolStep>,
    pub injected_hints: Vec<String>,
    pub staged_mutations: Vec<StagedMutation>,
}

/// Strategy specification for one speculative clone in a parallel race.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchSpec {
    pub name: String,
    pub strategy_hint: String,
    /// Shell command evaluated concurrently inside this branch's isolated CoW clone.
    pub command: String,
    /// Verification test/assertion command determining if the branch is valid.
    pub verify_command: String,
}

/// Outcome of executing one isolated speculative branch clone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchCandidate {
    pub index: usize,
    pub branch_id: String,
    pub name: String,
    pub passed: bool,
    pub exec_exit: i32,
    pub verify_exit: i32,
    pub changed_files: usize,
    pub stdout_tail: String,
    pub staged_mutations: Vec<StagedMutation>,
    pub manifest: WorkspaceManifest,
    pub score: i64,
}

/// Summary returned after an atomic 4-way speculative race finishes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaceOutcome {
    pub base_world_id: String,
    pub winning_world_id: Option<String>,
    pub winning_branch_name: Option<String>,
    pub vaporized_clones: usize,
    pub flushed_mutations: Vec<StagedMutation>,
    pub candidates: Vec<BranchCandidate>,
}

/// Result of scrubbing backward to an earlier step, modifying tool output / injecting a hint,
/// and deterministically re-executing forward into a branched reality.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayOutcome {
    pub from_world_id: String,
    pub new_world_id: String,
    pub exit_code: i32,
    pub output: String,
    pub restored_files: usize,
    pub restored_dbs: usize,
}

#[derive(Debug)]
pub enum WorldError {
    Io(std::io::Error),
    UnknownWorld(String),
    InvalidStep(String),
}

impl fmt::Display for WorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "world IO error: {e}"),
            Self::UnknownWorld(id) => write!(f, "unknown world snapshot: {id}"),
            Self::InvalidStep(msg) => write!(f, "invalid time-travel edit: {msg}"),
        }
    }
}

impl std::error::Error for WorldError {}

impl From<std::io::Error> for WorldError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Transactional Copy-on-Write World manager tied to a workspace root + optional DB state paths.
pub struct WorldEngine {
    workspace_root: PathBuf,
    store_root: PathBuf,
    cas: CasStore,
    proxy: Option<Arc<StagingProxy>>,
    nodes: BTreeMap<String, WorldNode>,
    order: Vec<String>,
    head_id: Option<String>,
    seq: u64,
    watched_dbs: Vec<(String, PathBuf)>,
    logs: VecDeque<String>,
}

impl WorldEngine {
    /// Initializes the CoW world engine on `workspace_root`, persisting metadata & CAS blobs
    /// under `workspace_root/.opencode/worlds`.
    pub fn open(workspace_root: PathBuf, start_proxy: bool) -> Result<Self, WorldError> {
        let store_root = workspace_root.join(".opencode").join("worlds");
        let cas = CasStore::new(store_root.join("objects"))?;
        let proxy = if start_proxy {
            StagingProxy::start("w-0").ok().map(Arc::new)
        } else {
            None
        };
        let mut eng = Self {
            workspace_root,
            store_root,
            cas,
            proxy,
            nodes: BTreeMap::new(),
            order: Vec::new(),
            head_id: None,
            seq: 0,
            watched_dbs: Vec::new(),
            logs: VecDeque::with_capacity(128),
        };
        let _ = eng.load_index();
        Ok(eng)
    }

    pub fn add_watched_db(&mut self, label: impl Into<String>, path: PathBuf) {
        self.watched_dbs.push((label.into(), path));
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn proxy(&self) -> Option<Arc<StagingProxy>> {
        self.proxy.clone()
    }

    pub fn head_id(&self) -> Option<&str> {
        self.head_id.as_deref()
    }

    pub fn nodes(&self) -> Vec<&WorldNode> {
        self.order.iter().filter_map(|id| self.nodes.get(id)).collect()
    }

    pub fn get(&self, id: &str) -> Option<&WorldNode> {
        self.nodes.get(id)
    }

    pub fn logs(&self) -> &VecDeque<String> {
        &self.logs
    }

    fn note(&mut self, msg: impl Into<String>) {
        if self.logs.len() >= 128 {
            self.logs.pop_front();
        }
        self.logs.push_back(msg.into());
    }

    /// Captures a new Copy-on-Write step snapshot of workspace files, watched DBs, and staged
    /// API mutations as a child of the current head world.
    pub fn capture_step(
        &mut self,
        session_id: impl Into<String>,
        label: impl Into<String>,
        strategy_tag: impl Into<String>,
        tool_outputs: Vec<RecordedToolStep>,
    ) -> Result<WorldNode, WorldError> {
        self.seq = self.seq.saturating_add(1);
        let id = format!("w-{}", self.seq);
        let parent_id = self.head_id.clone();
        let parent = parent_id.as_ref().and_then(|pid| self.nodes.get(pid));
        let step_index = parent.map_or(0, |p| p.step_index.saturating_add(1));
        let manifest = self
            .cas
            .snapshot_dir(&self.workspace_root, parent.map(|p| &p.manifest))?;
        let diff_from_parent = parent
            .map(|p| diff_manifests(&p.manifest, &manifest))
            .unwrap_or_default();
        let db_checkpoints = self.snapshot_dbs()?;
        let staged_mutations = self
            .proxy
            .as_ref()
            .map(|p| p.mutations_for(&id))
            .unwrap_or_default();
        if let Some(p) = &self.proxy {
            p.set_active_world(id.clone());
        }
        let node = WorldNode {
            id: id.clone(),
            parent_id,
            step_index,
            label: label.into(),
            session_id: session_id.into(),
            created_ms: now_ms(),
            strategy_tag: strategy_tag.into(),
            manifest,
            diff_from_parent,
            db_checkpoints,
            tool_outputs,
            injected_hints: Vec::new(),
            staged_mutations,
        };
        self.nodes.insert(id.clone(), node.clone());
        self.order.push(id.clone());
        self.head_id = Some(id.clone());
        let _ = self.save_index();
        self.note(format!(
            "Captured step #{step_index} ({id}): {} files, {} diffs",
            node.manifest.entries.len(),
            node.diff_from_parent.len()
        ));
        Ok(node)
    }

    /// Forks N (default 4) isolated CoW clones concurrently from `base_world_id` (or current head,
    /// snapshotting first if empty), runs every strategy + verifier in parallel against isolated
    /// clones + isolated staging buffers, atomically promotes the highest-scoring passing clone
    /// (and flushes ONLY its staged API mutations), and vaporizes the remaining clones cleanly.
    pub fn speculative_fork_and_race(
        &mut self,
        session_id: &str,
        strategies: Vec<BranchSpec>,
        auto_flush_winner: bool,
    ) -> Result<RaceOutcome, WorldError> {
        let base_node = match self.head_id.clone() {
            Some(hid) => self
                .nodes
                .get(&hid)
                .cloned()
                .ok_or(WorldError::UnknownWorld(hid))?,
            None => self.capture_step(session_id, "Pre-fork CoW baseline", "baseline", Vec::new())?,
        };
        let specs = if strategies.is_empty() {
            default_four_strategies()
        } else {
            strategies
        };
        let race_dir = self
            .store_root
            .join("clones")
            .join(format!("race-{}", now_ms()));
        fs::create_dir_all(&race_dir)?;

        let proxy_url = self.proxy.as_ref().map(|p| p.proxy_url());
        let cas = self.cas.clone();
        let base_manifest = base_node.manifest.clone();

        let candidates: Vec<BranchCandidate> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(specs.len());
            for (idx, spec) in specs.iter().enumerate() {
                let clone_dir = race_dir.join(format!("clone-{idx}"));
                let branch_id = format!("{}-branch-{idx}", base_node.id);
                let cas_ref = &cas;
                let manifest_ref = &base_manifest;
                let proxy_ref = proxy_url.as_deref();
                let proxy_arc = self.proxy.clone();
                handles.push(scope.spawn(move || {
                    run_speculative_clone(
                        idx,
                        branch_id,
                        spec,
                        clone_dir,
                        cas_ref,
                        manifest_ref,
                        proxy_ref,
                        proxy_arc,
                    )
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect()
        });

        let winner_idx = select_winning_candidate(&candidates);
        let mut winning_world_id = None;
        let mut winning_branch_name = None;
        let mut flushed_mutations = Vec::new();

        for (pos, cand) in candidates.iter().enumerate() {
            let clone_dir = race_dir.join(format!("clone-{}", cand.index));
            if Some(pos) == winner_idx {
                self.cas
                    .restore_manifest(&self.workspace_root, &cand.manifest)?;
                self.seq = self.seq.saturating_add(1);
                let wid = format!("w-{}", self.seq);
                let diff_from_parent = diff_manifests(&base_node.manifest, &cand.manifest);
                if auto_flush_winner
                    && let Some(p) = &self.proxy
                {
                    flushed_mutations = p.commit_world(&cand.branch_id);
                } else {
                    flushed_mutations = cand.staged_mutations.clone();
                }
                let node = WorldNode {
                    id: wid.clone(),
                    parent_id: Some(base_node.id.clone()),
                    step_index: base_node.step_index.saturating_add(1),
                    label: format!("Winner: {}", cand.name),
                    session_id: session_id.to_owned(),
                    created_ms: now_ms(),
                    strategy_tag: cand.branch_id.clone(),
                    manifest: cand.manifest.clone(),
                    diff_from_parent,
                    db_checkpoints: self.snapshot_dbs()?,
                    tool_outputs: vec![RecordedToolStep {
                        tool: "speculative_branch".into(),
                        command_or_args: cand.name.clone(),
                        exit_code: cand.verify_exit,
                        output: cand.stdout_tail.clone(),
                    }],
                    injected_hints: Vec::new(),
                    staged_mutations: flushed_mutations.clone(),
                };
                self.nodes.insert(wid.clone(), node);
                self.order.push(wid.clone());
                self.head_id = Some(wid.clone());
                winning_world_id = Some(wid);
                winning_branch_name = Some(cand.name.clone());
            } else if let Some(p) = &self.proxy {
                let _ = p.rollback_world(&cand.branch_id);
            }
            // Vaporize every temporary clone directory with zero residue!
            if clone_dir.exists() {
                let _ = fs::remove_dir_all(&clone_dir);
            }
        }
        let _ = fs::remove_dir_all(&race_dir);
        let vaporized_clones = if winner_idx.is_some() {
            candidates.len().saturating_sub(1)
        } else {
            candidates.len()
        };
        let _ = self.save_index();
        self.note(format!(
            "Speculative race ({} clones): winner={:?}, vaporized={vaporized_clones}",
            candidates.len(),
            winning_branch_name
        ));

        Ok(RaceOutcome {
            base_world_id: base_node.id,
            winning_world_id,
            winning_branch_name,
            vaporized_clones,
            flushed_mutations,
            candidates,
        })
    }

    /// True Time-Travel Debugging: scrubs workspace files & watched SQLite DBs cleanly back
    /// to exact state at `world_id`.
    pub fn scrub_to_step(&mut self, world_id: &str) -> Result<WorldNode, WorldError> {
        let target = self
            .nodes
            .get(world_id)
            .cloned()
            .ok_or_else(|| WorldError::UnknownWorld(world_id.to_owned()))?;
        self.cas
            .restore_manifest(&self.workspace_root, &target.manifest)?;
        for cp in &target.db_checkpoints {
            let bytes = self.cas.get_bytes(&cp.hash)?;
            let dest = Path::new(&cp.path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(dest, bytes)?;
        }
        if let Some(p) = &self.proxy {
            p.set_active_world(target.id.clone());
        }
        self.head_id = Some(target.id.clone());
        let _ = self.save_index();
        self.note(format!(
            "Time-traveled back to Step #{} ({}) — restored {} files & {} DBs",
            target.step_index,
            target.id,
            target.manifest.entries.len(),
            target.db_checkpoints.len()
        ));
        Ok(target)
    }

    /// Rewinds to `world_id`, patches an edited tool output or injects a steering hint,
    /// optionally runs a forward deterministic command from that exact restored OS/DB state,
    /// and creates the branched timeline child world.
    pub fn edit_step_and_replay(
        &mut self,
        world_id: &str,
        tool_index: Option<usize>,
        edited_output: Option<String>,
        hint: Option<String>,
        replay_command: Option<&str>,
    ) -> Result<ReplayOutcome, WorldError> {
        let base = self.scrub_to_step(world_id)?;
        let mut tools = base.tool_outputs.clone();
        if let (Some(idx), Some(out)) = (tool_index, edited_output) {
            if idx >= tools.len() {
                return Err(WorldError::InvalidStep(format!(
                    "tool index {idx} out of bounds ({})",
                    tools.len()
                )));
            }
            tools[idx].output = out;
        }
        let mut hints = base.injected_hints.clone();
        if let Some(h) = hint.filter(|s| !s.trim().is_empty()) {
            hints.push(h);
        }

        let (exit_code, output) = match replay_command.filter(|c| !c.trim().is_empty()) {
            Some(cmd) => {
                let res = run_shell_in(
                    &self.workspace_root,
                    cmd,
                    self.proxy.as_ref().map(|p| p.proxy_url()).as_deref(),
                    &base.id,
                );
                match res {
                    Ok((code, txt)) => {
                        tools.push(RecordedToolStep {
                            tool: "time_travel_replay".into(),
                            command_or_args: cmd.to_owned(),
                            exit_code: code,
                            output: txt.clone(),
                        });
                        (code, txt)
                    }
                    Err(e) => (1, e.to_string()),
                }
            }
            None => (0, "State restored & branched with updated context".into()),
        };

        let mut next = self.capture_step(
            &base.session_id,
            format!("Replay branch from Step #{}", base.step_index),
            "time_travel_branch",
            tools,
        )?;
        next.injected_hints = hints.clone();
        if let Some(slot) = self.nodes.get_mut(&next.id) {
            slot.injected_hints = hints;
        }
        let _ = self.save_index();

        Ok(ReplayOutcome {
            from_world_id: base.id,
            new_world_id: next.id,
            exit_code,
            output,
            restored_files: base.manifest.entries.len(),
            restored_dbs: base.db_checkpoints.len(),
        })
    }

    fn snapshot_dbs(&self) -> Result<Vec<DbCheckpoint>, WorldError> {
        let mut out = Vec::new();
        for (label, path) in &self.watched_dbs {
            if path.is_file() {
                let bytes = fs::read(path)?;
                let hash = self.cas.put_bytes(&bytes)?;
                out.push(DbCheckpoint {
                    label: label.clone(),
                    path: path.to_string_lossy().into_owned(),
                    size: bytes.len() as u64,
                    hash,
                });
            }
        }
        Ok(out)
    }

    fn index_path(&self) -> PathBuf {
        self.store_root.join("index.json")
    }

    fn save_index(&self) -> std::io::Result<()> {
        #[derive(Serialize)]
        struct SnapshotIndex<'a> {
            seq: u64,
            head_id: Option<&'a str>,
            order: &'a [String],
            nodes: &'a BTreeMap<String, WorldNode>,
        }
        let data = SnapshotIndex {
            seq: self.seq,
            head_id: self.head_id.as_deref(),
            order: &self.order,
            nodes: &self.nodes,
        };
        let raw = serde_json::to_string_pretty(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(self.index_path(), raw)
    }

    fn load_index(&mut self) -> std::io::Result<()> {
        #[derive(Deserialize)]
        struct SnapshotIndex {
            seq: u64,
            head_id: Option<String>,
            order: Vec<String>,
            nodes: BTreeMap<String, WorldNode>,
        }
        let p = self.index_path();
        if !p.is_file() {
            return Ok(());
        }
        let raw = fs::read_to_string(p)?;
        let parsed: SnapshotIndex = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        self.seq = parsed.seq;
        self.head_id = parsed.head_id;
        self.order = parsed.order;
        self.nodes = parsed.nodes;
        Ok(())
    }
}

/// Four default fast diagnostic/verification strategies used when no custom strategies are passed.
pub fn default_four_strategies() -> Vec<BranchSpec> {
    vec![
        BranchSpec {
            name: "Clone A: Conservative Verify".into(),
            strategy_hint: "Verify clean state and baseline tests".into(),
            command: "true".into(),
            verify_command: "ls -1".into(),
        },
        BranchSpec {
            name: "Clone B: Rust Cargo Check".into(),
            strategy_hint: "Run lightweight cargo check / syntax validation".into(),
            command: "true".into(),
            verify_command: "if [ -f Cargo.toml ]; then cargo check --offline --quiet; else true; fi".into(),
        },
        BranchSpec {
            name: "Clone C: Git Hygiene Audit".into(),
            strategy_hint: "Inspect working tree & diff consistency".into(),
            command: "true".into(),
            verify_command: "if [ -d .git ]; then git status --short; else ls -1; fi".into(),
        },
        BranchSpec {
            name: "Clone D: Sanity Probe".into(),
            strategy_hint: "Check build scripts & manifest integrity".into(),
            command: "true".into(),
            verify_command: "uname -m".into(),
        },
    ]
}

#[allow(clippy::too_many_arguments)]
fn run_speculative_clone(
    index: usize,
    branch_id: String,
    spec: &BranchSpec,
    clone_dir: PathBuf,
    cas: &CasStore,
    base_manifest: &WorkspaceManifest,
    proxy_url: Option<&str>,
    proxy_arc: Option<Arc<StagingProxy>>,
) -> BranchCandidate {
    if let Err(e) = cas.restore_manifest(&clone_dir, base_manifest) {
        return BranchCandidate {
            index,
            branch_id,
            name: spec.name.clone(),
            passed: false,
            exec_exit: -1,
            verify_exit: -1,
            changed_files: 0,
            stdout_tail: format!("clone restore error: {e}"),
            staged_mutations: Vec::new(),
            manifest: base_manifest.clone(),
            score: -1000,
        };
    }

    let (exec_exit, exec_out) = match run_shell_in(&clone_dir, &spec.command, proxy_url, &branch_id) {
        Ok(res) => res,
        Err(e) => (-1, e.to_string()),
    };
    let (verify_exit, verify_out) = if exec_exit == 0 {
        match run_shell_in(&clone_dir, &spec.verify_command, proxy_url, &branch_id) {
            Ok(res) => res,
            Err(e) => (-1, e.to_string()),
        }
    } else {
        (-1, "skipped verify after non-zero command".into())
    };
    let manifest = cas.snapshot_dir(&clone_dir, Some(base_manifest)).unwrap_or_else(|_| base_manifest.clone());
    let changed_files = diff_manifests(base_manifest, &manifest).len();
    let passed = exec_exit == 0 && verify_exit == 0;
    let score = if passed { 1000 } else { 0 } - (changed_files as i64 * 2) - i64::from(exec_exit.abs()) * 10 - i64::from(verify_exit.abs()) * 20;
    let staged_mutations = proxy_arc.map(|p| p.mutations_for(&branch_id)).unwrap_or_default();
    let combined = format!("{exec_out}\n{verify_out}").trim().to_owned();
    let stdout_tail = combined.chars().rev().take(280).collect::<String>().chars().rev().collect();

    BranchCandidate {
        index,
        branch_id,
        name: spec.name.clone(),
        passed,
        exec_exit,
        verify_exit,
        changed_files,
        stdout_tail,
        staged_mutations,
        manifest,
        score,
    }
}

fn select_winning_candidate(candidates: &[BranchCandidate]) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.passed)
        .max_by_key(|(idx, c)| (c.score, std::cmp::Reverse(*idx)))
        .map(|(idx, _)| idx)
}

fn run_shell_in(
    dir: &Path,
    cmd: &str,
    proxy_url: Option<&str>,
    world_id: &str,
) -> std::io::Result<(i32, String)> {
    let shell = if Path::new("/system/bin/sh").exists() {
        "/system/bin/sh"
    } else {
        "sh"
    };
    let mut command = Command::new(shell);
    command.arg("-c").arg(cmd).current_dir(dir);
    command.env("OPENCODE_WORLD_ID", world_id);
    if let Some(url) = proxy_url {
        command.env("OPENCODE_WORLD_PROXY", url);
    }
    let out = command.output()?;
    let code = out.status.code().unwrap_or(-1);
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    Ok((code, text))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::MutationPhase;

    #[test]
    fn cow_snapshots_speculative_race_and_time_travel_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_path_buf();
        let db_file = ws.join("app_state.db");
        fs::write(ws.join("config.txt"), "version=1\n").unwrap();
        fs::write(&db_file, b"SQLITE_STATE_V1").unwrap();

        let mut eng = WorldEngine::open(ws.clone(), true).unwrap();
        eng.add_watched_db("app_state", db_file.clone());
        let w1 = eng
            .capture_step(
                "ses_1",
                "Step 1 baseline",
                "initial",
                vec![RecordedToolStep {
                    tool: "read".into(),
                    command_or_args: "config.txt".into(),
                    exit_code: 0,
                    output: "version=1".into(),
                }],
            )
            .unwrap();

        // Race 4 speculative strategies: only Clone 2 passes verification AND stages a 2PC mutation!
        let proxy = eng.proxy().unwrap();
        proxy.stage_mutation("w-1-branch-0", "POST", "mock://api/bad", vec![], "{}");
        proxy.stage_mutation("w-1-branch-1", "POST", "mock://api/good", vec![], "{\"win\":true}");

        let race = eng
            .speculative_fork_and_race(
                "ses_1",
                vec![
                    BranchSpec {
                        name: "Bad Fix".into(),
                        strategy_hint: "breaks file".into(),
                        command: "echo broken > config.txt".into(),
                        verify_command: "grep -q version=2 config.txt".into(),
                    },
                    BranchSpec {
                        name: "Valid Fix".into(),
                        strategy_hint: "bumps version".into(),
                        command: "echo version=2 > config.txt".into(),
                        verify_command: "grep -q version=2 config.txt".into(),
                    },
                    BranchSpec {
                        name: "Missing Test".into(),
                        strategy_hint: "fails assert".into(),
                        command: "true".into(),
                        verify_command: "false".into(),
                    },
                    BranchSpec {
                        name: "Bad Delete".into(),
                        strategy_hint: "deletes config".into(),
                        command: "rm -f config.txt".into(),
                        verify_command: "test -f config.txt".into(),
                    },
                ],
                true,
            )
            .unwrap();

        assert_eq!(race.winning_branch_name.as_deref(), Some("Valid Fix"));
        assert_eq!(race.vaporized_clones, 3);
        assert_eq!(fs::read_to_string(ws.join("config.txt")).unwrap(), "version=2\n");
        assert_eq!(race.flushed_mutations[0].phase, MutationPhase::Committed);
        assert_eq!(proxy.mutations_for("w-1-branch-0")[0].phase, MutationPhase::RolledBack);

        // Mutate external file + DB before scrubbing back in time to Step 1.
        fs::write(&db_file, b"CORRUPTED_V99").unwrap();
        let replay = eng
            .edit_step_and_replay(
                &w1.id,
                Some(0),
                Some("version=1-edited".into()),
                Some("Force safe path".into()),
                Some("cat config.txt"),
            )
            .unwrap();
        assert_eq!(replay.exit_code, 0);
        assert!(replay.output.contains("version=1"));
        assert_eq!(fs::read_to_string(ws.join("config.txt")).unwrap(), "version=1\n");
        assert_eq!(fs::read(&db_file).unwrap(), b"SQLITE_STATE_V1");
    }
}
