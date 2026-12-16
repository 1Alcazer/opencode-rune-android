//! Responsive UI overlay for **Cordis Microkernel + Creator Mode**, **Copy-on-Write Worlds +
//! 4-Way Speculative Branching & Time-Travel**, and **Trace-to-WASM JIT Distillation**.

use opencode_cordis::{BuiltinHookKind, PluginPhase};
use opencode_ui::dialog::DialogSize;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::scroller::{Bar, scroller};
use opencode_ui::style::{UI, field};
use opencode_ui::widgets::{BODY, DIALOG_CLOSE, LABEL, button, modal, overlay};
use rune::{Cx, El, Key, KeyEvent, Spring, TextEdit, TextStyle, Transition, Tx, col, el, icon, row, spacer, text};
use rune_kit::{ButtonVariant, Switch};

use crate::state::{
    ActiveTab, IntelligenceHost, IntelligenceState, capture_and_distill_custom, capture_step_now,
    close_dialog, commit_staged_api_calls, compile_selected_trace, create_creator_extension,
    create_creator_template, fork_four_worlds, replay_from_selected_world,
    rollback_staged_api_calls, run_compiled_wasm, scrub_to_selected_world, selected_routine,
    send_deopt_to_composer, stage_demo_or_api_mutation, toggle_cordis_plugin,
    unload_cordis_plugin,
};

const TITLE: TextStyle = TextStyle::new(15.0, 530.0).lh(20.0);
const MONO_SM: TextStyle = TextStyle::new(11.0, 440.0).mono().lh(16.0);
const CAPTION: TextStyle = TextStyle::new(12.0, 440.0).lh(17.0);

pub fn layer<H: IntelligenceHost + 'static>(s: &H, p: &Pal, cx: &Cx<H>) -> Vec<El> {
    let st = s.intel();
    if !st.open {
        return Vec::new();
    }
    let zoom = s.zoom().max(0.5);
    let win = cx.layout_size("zoom").unwrap_or([1280.0 / zoom, 820.0 / zoom]);
    let size = if win[0] < 720.0 { DialogSize::Large } else { DialogSize::XLarge };
    let card_w = size.width(win[0]);
    let card_h = size.height(win[1]);

    let body = match st.tab {
        ActiveTab::Cordis => cordis_panel::<H>(p, st),
        ActiveTab::Worlds => worlds_panel::<H>(p, st),
        ActiveTab::Jit => jit_panel::<H>(p, st),
    };

    let card = overlay(p, col())
        .key("intelligence-studio")
        .role("dialog")
        .label("OpenCode Intelligence Studio")
        .w(card_w)
        .h(card_h)
        .radius(12.0)
        .fill(p.bg_base)
        .border(1.0, p.border)
        .transition(Transition::none())
        .motion(Spring::NONE)
        .modal(true, |h: &mut H| close_dialog(h, &mut Tx::default()))
        .child(header::<H>(p, st))
        .child(
            scroller("intelligence-scroll")
                .bar(Bar::MenuScroll)
                .build::<H>(
                    p,
                    col().w_full().grow(1.0).min_h(0.0).px(12.0).py(12.0).gap(12.0),
                    body,
                ),
        )
        .child(footer(p, st));

    modal("intelligence", p, card, Some(size.top(win[1])))
}

pub fn handle_key<H: IntelligenceHost + 'static>(host: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !host.intel().open {
        return false;
    }
    if ev.key == Key::Escape {
        close_dialog(host, tx);
        return true;
    }
    false
}

fn header<H: IntelligenceHost + 'static>(p: &Pal, st: &IntelligenceState) -> El {
    let close = row()
        .key("intel-close")
        .role("button")
        .label("Close")
        .size(32.0, 32.0)
        .center()
        .radius(6.0)
        .hover(p.hover)
        .on_press_tx(|h: &mut H, tx| close_dialog(h, tx))
        .child(icon(&DIALOG_CLOSE, 14.0).color(p.icon_muted));

    let tabs = row()
        .key("intel-tabs")
        .w_full()
        .gap(6.0)
        .px(12.0)
        .pb(10.0)
        .wrap()
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
        .child(tab_btn::<H>(p, "tab-cordis", "Cordis & Creator", st.tab == ActiveTab::Cordis, ActiveTab::Cordis))
        .child(tab_btn::<H>(p, "tab-worlds", "CoW Worlds", st.tab == ActiveTab::Worlds, ActiveTab::Worlds))
        .child(tab_btn::<H>(p, "tab-jit", "WASM JIT", st.tab == ActiveTab::Jit, ActiveTab::Jit));

    col()
        .w_full()
        .child(
            row()
                .w_full()
                .px(12.0)
                .pt(12.0)
                .pb(8.0)
                .center_y()
                .child(text("Intelligence Kernel").font(TITLE).color(p.text))
                .child(spacer())
                .child(close),
        )
        .child(tabs)
}

fn tab_btn<H: IntelligenceHost + 'static>(
    p: &Pal,
    key: &'static str,
    label: &'static str,
    active: bool,
    target: ActiveTab,
) -> El {
    let variant = if active { ButtonVariant::Neutral } else { ButtonVariant::GhostMuted };
    button(label, variant)
        .on_press_tx(move |h: &mut H, tx| {
            h.intel_mut().tab = target;
            tx.instant();
        })
        .build(kit(p))
        .key(key)
}

fn footer(p: &Pal, st: &IntelligenceState) -> El {
    let line = if st.busy { &st.busy_label } else { &st.status_line };
    row()
        .key("intel-footer")
        .w_full()
        .px(12.0)
        .py(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border)
        .fill(p.layer1)
        .child(text(line.clone()).font(MONO_SM).color(p.muted).truncate().grow(1.0).min_w(0.0))
}

fn section_card(p: &Pal, key: &str, heading: &str, subtitle: &str, content: El) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .fill(p.layer1)
        .border(1.0, p.border_muted)
        .child(
            col()
                .gap(2.0)
                .child(text(heading.to_owned()).font(LABEL).color(p.text))
                .child(text(subtitle.to_owned()).font(CAPTION).color(p.muted)),
        )
        .child(content)
}

fn input_box<H: IntelligenceHost + 'static>(
    edit: &TextEdit,
    p: &Pal,
    key: &str,
    placeholder: &str,
    accessor: fn(&mut H) -> &mut TextEdit,
) -> El {
    let editable = field(edit, UI)
        .key(key.to_owned())
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(p.text)
        .placeholder(placeholder.to_owned(), p.muted)
        .caret(p.text, p.selection)
        .selection_style(p.field_selection)
        .label(placeholder.to_owned())
        .on_edit(accessor);

    row()
        .w_full()
        .h(34.0)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .fill(p.bg_base)
        .border(1.0, p.border)
        .child(editable)
}

// ── Tab 1: Cordis Microkernel & Creator Mode ────────────────────────────────────────────────────

fn cordis_panel<H: IntelligenceHost + 'static>(p: &Pal, st: &IntelligenceState) -> El {
    let summary = st.cordis.summary_json();
    let header_stats = text(format!(
        "Active: {}  |  Waiting DAG: {}  |  Capabilities: {}  |  LIFO Disposables: {}",
        summary["active_plugins"],
        summary["waiting_plugins"],
        summary["active_capabilities"],
        summary["tracked_disposables"]
    ))
    .font(MONO_SM)
    .color(p.accent);

    let mut plugin_list = col().w_full().gap(6.0);
    for pl in st.cordis.plugins() {
        let id = pl.spec.id.clone();
        let id_unload = id.clone();
        let enabled = pl.spec.enabled;
        let phase_str = match &pl.phase {
            PluginPhase::Active => "ACTIVE".to_owned(),
            PluginPhase::Disabled => "DISABLED".to_owned(),
            PluginPhase::WaitingFor(reqs) => format!("WAITING({})", reqs.join(", ")),
            PluginPhase::Failed(err) => format!("FAILED: {err}"),
        };
        let phase_color = match &pl.phase {
            PluginPhase::Active => p.success,
            PluginPhase::Disabled => p.muted,
            PluginPhase::WaitingFor(_) => p.warning,
            PluginPhase::Failed(_) => p.danger,
        };
        let caps = format!(
            "provides [{}] requires [{}] | fires={} muts={} disp={}",
            pl.spec.provides.join(", "),
            pl.spec.requires.join(", "),
            pl.metrics.hooks_fired,
            pl.metrics.mutations,
            st.cordis.disposables_for(&id).len()
        );
        let sw = Switch::new(enabled)
            .web()
            .label(id.clone())
            .hide_label()
            .on_toggle_tx(move |h: &mut H, _| toggle_cordis_plugin(h, &id, !enabled))
            .build(kit(p));

        let mut trailing = row()
            .gap(6.0)
            .center_y()
            .child(text(phase_str).font(MONO_SM).color(phase_color))
            .child(sw);
        if pl.origin != opencode_cordis::PluginOrigin::CoreSubsystem {
            trailing = trailing.child(
                button("Unload", ButtonVariant::GhostMuted)
                    .on_press_tx(move |h: &mut H, _| unload_cordis_plugin(h, &id_unload))
                    .build(kit(p)),
            );
        }

        plugin_list = plugin_list.child(
            row()
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(p.bg_base)
                .border(1.0, p.border_muted)
                .center_y()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(format!("{} ({})", pl.spec.title, pl.spec.id)).font(BODY).color(p.text).truncate())
                        .child(text(caps).font(MONO_SM).color(p.muted).truncate()),
                )
                .child(trailing),
        );
    }

    let templates = row()
        .w_full()
        .gap(6.0)
        .wrap()
        .child(
            button("+ Strict Guard", ButtonVariant::Outline)
                .on_press_tx(|h: &mut H, _| create_creator_template(h, "strict-security"))
                .build(kit(p)),
        )
        .child(
            button("+ ARM64 Prompt Hook", ButtonVariant::Outline)
                .on_press_tx(|h: &mut H, _| create_creator_template(h, "android-concise"))
                .build(kit(p)),
        )
        .child(
            button("+ Custom Observer", ButtonVariant::Outline)
                .on_press_tx(|h: &mut H, _| create_creator_template(h, "observer"))
                .build(kit(p)),
        );

    let stage_label = st.creator_stage.label();
    let act_label = st.creator_action.label();
    let creator_form = col()
        .w_full()
        .gap(8.0)
        .child(templates)
        .child(input_box::<H>(&st.creator_id, p, "creator-id", "Plugin ID (e.g. safe-arm64)", |h| &mut h.intel_mut().creator_id))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .wrap()
                .child(
                    button(format!("Stage: {stage_label}"), ButtonVariant::Ghost)
                        .on_press_tx(|h: &mut H, _| {
                            let cur = h.intel().creator_stage;
                            let pos = BuiltinHookKind::ALL.iter().position(|x| *x == cur).unwrap_or(0);
                            h.intel_mut().creator_stage = BuiltinHookKind::ALL[(pos + 1) % BuiltinHookKind::ALL.len()];
                        })
                        .build(kit(p)),
                )
                .child(
                    button(format!("Action: {act_label}"), ButtonVariant::Ghost)
                        .on_press_tx(|h: &mut H, _| {
                            let next = h.intel().creator_action.cycle();
                            h.intel_mut().creator_action = next;
                        })
                        .build(kit(p)),
                ),
        )
        .child(input_box::<H>(&st.creator_match, p, "creator-match", "Match substring (empty = all)", |h| &mut h.intel_mut().creator_match))
        .child(input_box::<H>(&st.creator_text, p, "creator-text", "Hook payload / reason / route", |h| &mut h.intel_mut().creator_text))
        .child(
            button("Hot-Load Creator Plugin", ButtonVariant::Submit)
                .on_press_tx(|h: &mut H, _| create_creator_extension(h))
                .build(kit(p)),
        );

    col()
        .w_full()
        .gap(12.0)
        .child(section_card(
            p,
            "cordis-dag",
            "Dissolved Microkernel & Spatial Capability DAG",
            "Toggle any subsystem or plugin: disabling cascades LIFO disposal and suspends dependents until restored.",
            col().w_full().gap(8.0).child(header_stats).child(plugin_list),
        ))
        .child(section_card(
            p,
            "cordis-creator",
            "Creator Mode — Live Self-Extension",
            "Author & hot-load persistent Cordis interceptor plugins directly at runtime without restarting.",
            creator_form,
        ))
}

// ── Tab 2: Copy-on-Write Worlds, 4-Way Branching & Time-Travel ───────────────────────────────────

fn worlds_panel<H: IntelligenceHost + 'static>(p: &Pal, st: &IntelligenceState) -> El {
    let Some(world) = &st.world else {
        return text("Open or select a project to initialize CoW Worlds.").font(BODY).color(p.muted);
    };
    let head = world.head_id().unwrap_or("none");
    let proxy_info = match world.proxy() {
        Some(pr) => format!("2PC Staging Proxy: {}  |  Pending Staged: {}", pr.proxy_url(), pr.pending_count()),
        None => "2PC Staging Proxy: inactive".into(),
    };

    let controls = col()
        .w_full()
        .gap(8.0)
        .child(text(format!("Workspace: {}  |  Head: {head}  |  {proxy_info}", world.workspace_root().display())).font(MONO_SM).color(p.accent))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .wrap()
                .child(
                    button("Fork 4 Worlds Race", ButtonVariant::Submit)
                        .disabled(st.busy)
                        .on_press_tx(|h: &mut H, _| fork_four_worlds(h, None))
                        .build(kit(p)),
                )
                .child(
                    button("Snapshot Step", ButtonVariant::Outline)
                        .on_press_tx(|h: &mut H, _| capture_step_now(h, "manual", "Manual CoW checkpoint", Vec::new()))
                        .build(kit(p)),
                )
                .child(
                    button("Stage 2PC Call", ButtonVariant::Ghost)
                        .on_press_tx(|h: &mut H, _| stage_demo_or_api_mutation(h))
                        .build(kit(p)),
                )
                .child(
                    button("Commit 2PC", ButtonVariant::Ghost)
                        .on_press_tx(|h: &mut H, _| commit_staged_api_calls(h))
                        .build(kit(p)),
                )
                .child(
                    button("Rollback 2PC", ButtonVariant::GhostMuted)
                        .on_press_tx(|h: &mut H, _| rollback_staged_api_calls(h))
                        .build(kit(p)),
                ),
        )
        .child(input_box::<H>(&st.staging_url, p, "world-stage-url", "Outbound API URL (2PC proxy stage)", |h| &mut h.intel_mut().staging_url))
        .child(input_box::<H>(&st.staging_body, p, "world-stage-body", "API mutation JSON body", |h| &mut h.intel_mut().staging_body));

    let mut race_box = col().w_full().gap(6.0);
    if let Some(race) = &st.last_race {
        race_box = race_box.child(
            text(format!(
                "Winner: {}  |  Vaporized: {} clone(s)  |  Flushed 2PC: {}",
                race.winning_branch_name.as_deref().unwrap_or("None"),
                race.vaporized_clones,
                race.flushed_mutations.len()
            ))
            .font(LABEL)
            .color(p.success),
        );
        for cand in &race.candidates {
            let color = if cand.passed { p.success } else { p.danger };
            race_box = race_box.child(
                row()
                    .w_full()
                    .padding(6.0)
                    .radius(4.0)
                    .fill(p.bg_base)
                    .border(1.0, p.border_muted)
                    .child(text(format!("[{}] {}", if cand.passed { "PASS" } else { "FAIL" }, cand.name)).font(MONO_SM).color(color).truncate().grow(1.0).min_w(0.0))
                    .child(text(format!("exit={} diffs={} score={}", cand.verify_exit, cand.changed_files, cand.score)).font(MONO_SM).color(p.muted)),
            );
        }
    }

    let mut timeline = col().w_full().gap(6.0);
    for node in world.nodes().into_iter().rev().take(12) {
        let wid = node.id.clone();
        let wid_select = wid.clone();
        let is_head = world.head_id() == Some(wid.as_str());
        let is_selected = st.selected_world_id.as_deref() == Some(wid.as_str());
        let meta = format!(
            "{} | {} files | {} diffs | {} DBs | {} 2PC",
            &node.manifest.root_hash[..8.min(node.manifest.root_hash.len())],
            node.manifest.entries.len(),
            node.diff_from_parent.len(),
            node.db_checkpoints.len(),
            node.staged_mutations.len()
        );
        timeline = timeline.child(
            row()
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(if is_selected { p.layer2 } else { p.bg_base })
                .border(1.0, if is_head { p.accent } else { p.border_muted })
                .center_y()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(format!("Step #{} ({}) — {}", node.step_index, node.id, node.label)).font(BODY).color(p.text).truncate())
                        .child(text(meta).font(MONO_SM).color(p.muted).truncate()),
                )
                .child(
                    button("Scrub Here", ButtonVariant::Outline)
                        .on_press_tx(move |h: &mut H, _| scrub_to_selected_world(h, &wid_select))
                        .build(kit(p)),
                ),
        );
    }

    let replay_controls = col()
        .w_full()
        .gap(8.0)
        .child(input_box::<H>(&st.replay_hint, p, "world-replay-hint", "Time-travel hint or edited output", |h| &mut h.intel_mut().replay_hint))
        .child(input_box::<H>(&st.replay_cmd, p, "world-replay-cmd", "Command to replay forward", |h| &mut h.intel_mut().replay_cmd))
        .child(
            button("Rewind Selected Step & Replay Forward", ButtonVariant::Submit)
                .on_press_tx(|h: &mut H, _| replay_from_selected_world(h))
                .build(kit(p)),
        )
        .children(st.last_replay.as_ref().map(|rep| {
            text(format!(
                "Branched {} -> {} (exit {}, restored {} files/{} DBs): {}",
                rep.from_world_id,
                rep.new_world_id,
                rep.exit_code,
                rep.restored_files,
                rep.restored_dbs,
                rep.output.trim()
            ))
            .font(MONO_SM)
            .color(p.text)
        }));

    let mut out = col()
        .w_full()
        .gap(12.0)
        .child(section_card(p, "worlds-ops", "Every Step Is a Copy-on-Write World", "BLAKE3 workspace snapshots, SQLite state checkpoints, 2PC outbound staging proxy & 4-way clone races.", controls));
    if st.last_race.is_some() {
        out = out.child(section_card(p, "worlds-race", "Last 4-Way Speculative Race", "Winning branch promoted atomically; losing clones & API buffers vaporized.", race_box));
    }
    out.child(section_card(p, "worlds-timeline", "True Time-Travel Debugging", "Scrub to any historical world state, patch hints/outputs, and replay forward deterministically.", col().w_full().gap(8.0).child(timeline).child(replay_controls)))
}

// ── Tab 3: Intelligence Compiles Down to Code (Trace-to-WASM JIT) ───────────────────────────────

fn jit_panel<H: IntelligenceHost + 'static>(p: &Pal, st: &IntelligenceState) -> El {
    let Some(jit) = &st.jit else {
        return text("JIT engine initializing...").font(BODY).color(p.muted);
    };

    let stats = text(format!(
        "Profiled Traces: {}  |  Compiled .wasm: {}  |  Total Tokens Saved: {}",
        jit.signatures().len(),
        jit.routines().len(),
        jit.total_tokens_saved()
    ))
    .font(MONO_SM)
    .color(p.accent);

    let capture_box = col()
        .w_full()
        .gap(8.0)
        .child(input_box::<H>(&st.jit_title, p, "jit-title", "Workflow title", |h| &mut h.intel_mut().jit_title))
        .child(input_box::<H>(&st.jit_cmd, p, "jit-cmd", "Deterministic command / script step", |h| &mut h.intel_mut().jit_cmd))
        .child(
            button("Profile & Compile to .wasm", ButtonVariant::Submit)
                .on_press_tx(|h: &mut H, _| capture_and_distill_custom(h))
                .build(kit(p)),
        );

    let mut sig_list = col().w_full().gap(6.0);
    for sig in jit.signatures() {
        let sid = sig.signature_id.clone();
        sig_list = sig_list.child(
            row()
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(p.bg_base)
                .border(1.0, p.border_muted)
                .center_y()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(format!("{} ({}x, ~{} tok)", sig.title, sig.seen_count, sig.avg_llm_tokens)).font(BODY).color(p.text).truncate())
                        .child(text(format!("{} | tier={:?} | {} step(s)", sig.signature_id, sig.tier, sig.steps.len())).font(MONO_SM).color(p.muted)),
                )
                .child(
                    button("Distill .wasm", ButtonVariant::Outline)
                        .on_press_tx(move |h: &mut H, _| compile_selected_trace(h, &sid))
                        .build(kit(p)),
                ),
        );
    }

    let routine_box = match selected_routine(st) {
        Some(r) => {
            let rid = r.routine_id.clone();
            let rid2 = r.routine_id.clone();
            let preview_lines: String = r.wat_preview.lines().take(12).collect::<Vec<_>>().join("\n");
            let mut b = col()
                .w_full()
                .gap(8.0)
                .child(text(format!("{} v{}  |  {} bytes .wasm  |  runs={} deopts={} saved={} tok", r.routine_id, r.version, r.wasm_bytes_len, r.compiled_runs, r.deopt_count, r.tokens_saved_total)).font(MONO_SM).color(p.text))
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .wrap()
                        .child(
                            button("Run .wasm (0 Tokens)", ButtonVariant::Submit)
                                .disabled(st.busy)
                                .on_press_tx(move |h: &mut H, _| run_compiled_wasm(h, &rid, false))
                                .build(kit(p)),
                        )
                        .child(
                            button("Test De-opt Trap", ButtonVariant::Outline)
                                .disabled(st.busy)
                                .on_press_tx(move |h: &mut H, _| run_compiled_wasm(h, &rid2, true))
                                .build(kit(p)),
                        ),
                )
                .child(
                    el().w_full()
                        .padding(8.0)
                        .radius(6.0)
                        .fill(p.bg_base)
                        .border(1.0, p.border_muted)
                        .child(text(preview_lines).font(MONO_SM).color(p.muted)),
                );

            if let Some(last) = &st.last_jit_run {
                let msg = if last.succeeded {
                    format!("PASS in {} us | tokens spent: {} | tokens saved: ~{}", last.duration_us, last.tokens_spent, last.tokens_saved)
                } else {
                    format!("DEOPT in {} us — invariant violated", last.duration_us)
                };
                b = b.child(text(msg).font(LABEL).color(if last.succeeded { p.success } else { p.warning }));
                if last.deopt.is_some() {
                    b = b.child(
                        button("Hand Recovery Context Back to LLM", ButtonVariant::Submit)
                            .on_press_tx(|h: &mut H, tx| send_deopt_to_composer(h, tx))
                            .build(kit(p)),
                    );
                }
            }
            b
        }
        None => text("Select or profile a workflow to inspect its compiled .wasm bytecode.").font(BODY).color(p.muted),
    };

    col()
        .w_full()
        .gap(12.0)
        .child(section_card(p, "jit-capture", "Intelligence Compiles Down to Code", "Repeated trajectories compile into real sandboxed WebAssembly modules executed via wasmi at 0 LLM token cost.", col().w_full().gap(8.0).child(stats).child(capture_box)))
        .child(section_card(p, "jit-sigs", "Profiled Trajectory Signatures", "Captured automatically from session commands or compiled on demand.", sig_list))
        .child(section_card(p, "jit-wasm", "Compiled WebAssembly Module & De-optimization", "Runs with invariant guards; surprises trigger clean DeoptFrame handback into the LLM loop.", routine_box))
}
