//! Questionable-style floating Quester window for the Panel.
//!
//! Molded on PunishXIV/Questionable's `QuestWindow` + `ActiveQuestComponent` +
//! `RemainingTasksComponent`: compact auto-resizing floating window with
//! strict per-account state isolation via `Session::quester_ui`.

use std::path::Path;

use dear_imgui_rs::{Condition, Ui, WindowFlags};
use frontend_core::scripts::{
    available_quester_v2_quests, live_quester_view, truncate_task_label, CardSource,
    CompiledCardId, QuesterLiveView, ScriptRunState,
};
use serde_json::Value;

use crate::session::{script_active, PanelWindow, Session};
use crate::theme::{scale_px, scale_size, ACCENT, ERROR, WARN};

const QUESTER_CARD: &str = "Quester";

/// Draw the floating Quester window when open.
pub fn window(ui: &Ui, session: &mut Session) {
    if !session.quester_open {
        return;
    }
    let account = session.focused_name();
    let title = match account.as_deref() {
        Some(name) => format!("Quester — {name}###quester-window"),
        None => "Quester###quester-window".to_owned(),
    };
    let mut open = true;
    let viewport = ui.main_viewport();
    let pos = [
        viewport.pos()[0] + scale_px(ui, 36.0),
        viewport.pos()[1] + scale_px(ui, 36.0),
    ];
    crate::app::focus_if_requested(ui, session, PanelWindow::Quester);
    ui.window(&title)
        .opened(&mut open)
        .flags(WindowFlags::ALWAYS_AUTO_RESIZE | WindowFlags::NO_FOCUS_ON_APPEARING)
        .position(pos, Condition::FirstUseEver)
        .size_constraints(
            scale_size(ui, [320.0, 48.0]),
            scale_size(ui, [520.0, 680.0]),
        )
        .build(|| match account.as_deref() {
            Some(name) => draw_account_body(ui, session, name),
            None => ui.text_disabled("Select an account to configure or monitor Quester."),
        });
    session.quester_open = open;
}

fn draw_account_body(ui: &Ui, session: &mut Session, account: &str) {
    let _acct_scope = ui.push_id(account);
    let live = live_quester_view(account);
    let minimized = session
        .quester_ui
        .sync_from_profile(&session.scripts, &session.core, account)
        .minimized;
    draw_active_quest(ui, live.as_ref(), minimized);
    draw_controls_row(ui, session, account, minimized);
    if minimized {
        return;
    }
    ui.separator();
    draw_policy_rail(ui, session, account);
    ui.separator();
    draw_queue_section(ui, session, account);
    if let Some(view) = live.as_ref() {
        draw_remaining_tasks(ui, session, account, view);
    }
}

fn draw_active_quest(ui: &Ui, live: Option<&QuesterLiveView>, minimized: bool) {
    let Some(view) = live else {
        ui.text_disabled("Idle — pick quests below and press Start.");
        return;
    };
    draw_quest_heading(ui, view);
    draw_progress_bar(ui, view, minimized);
    draw_live_task_line(ui, view);
    if !minimized && !view.comment.trim().is_empty() {
        ui.text_disabled(&view.comment);
    }
    draw_shortages(ui, &view.preflight_shortages);
}

fn draw_quest_heading(ui: &Ui, view: &QuesterLiveView) {
    let name = view
        .active_quest_display
        .as_deref()
        .unwrap_or("No active quest");
    ui.text_colored(ACCENT, name);
    if let Some(stage) = view.stage {
        ui.same_line();
        ui.text_disabled(format!("[stage {stage}]"));
    }
}

fn draw_progress_bar(ui: &Ui, view: &QuesterLiveView, minimized: bool) {
    if minimized || view.step_total == 0 {
        return;
    }
    let frac = (view.step_index as f32 / view.step_total as f32).clamp(0.0, 1.0);
    let label = format!("{}/{}", view.step_index, view.step_total);
    ui.progress_bar(frac)
        .size([ui.content_region_avail()[0], scale_px(ui, 14.0)])
        .overlay_text(&label)
        .build();
}

fn draw_live_task_line(ui: &Ui, view: &QuesterLiveView) {
    if view.in_combat {
        let mode = if view.neural_combat {
            "In Combat [Neural PvE]"
        } else {
            "In Combat [Legacy]"
        };
        ui.text_colored(ACCENT, mode);
    } else if !view.current_task.is_empty() {
        let color = if view.running { ACCENT } else { WARN };
        ui.text_colored(color, &view.current_task);
    }
}

fn draw_shortages(ui: &Ui, shortages: &[String]) {
    if shortages.is_empty() {
        return;
    }
    ui.spacing();
    ui.text_colored(ERROR, "Preflight blocked — missing:");
    for line in shortages {
        ui.text_colored(WARN, format!("• {line}"));
    }
}

fn draw_controls_row(ui: &Ui, session: &mut Session, account: &str, minimized: bool) {
    let state = session.focused_script_state();
    let active = script_active(state);
    ui.spacing();
    draw_start_pause_stop(ui, session, state, active);
    ui.same_line();
    let min_label = if minimized { "+##qmin" } else { "-##qmin" };
    if ui.button(min_label) {
        let entry = session.quester_ui.for_account_mut(account);
        entry.minimized = !entry.minimized;
    }
    ui.set_item_tooltip(if minimized {
        "expand Quester details"
    } else {
        "minimize to compact HUD"
    });
}

fn draw_start_pause_stop(ui: &Ui, session: &mut Session, state: ScriptRunState, active: bool) {
    let quester_selected = matches!(
        session.script_sel.as_ref().and_then(|s| s.compiled_id()),
        Some(CompiledCardId::QUESTER)
    );
    {
        let _dis = (active || !quester_selected).then(|| ui.begin_disabled());
        if ui.button("Start##quester-win") {
            session.script_start_selected();
        }
    }
    if !quester_selected && ui.is_item_hovered() {
        ui.set_item_tooltip("Select Quester in the Scripts tab first");
    }
    ui.same_line();
    {
        let pause_ok =
            quester_selected && matches!(state, ScriptRunState::Running | ScriptRunState::Paused);
        let _dis = (!pause_ok).then(|| ui.begin_disabled());
        let label = if state == ScriptRunState::Paused {
            "Resume##quester-win"
        } else {
            "Pause##quester-win"
        };
        if ui.button(label) {
            session.script_toggle_pause();
        }
    }
    ui.same_line();
    {
        let _dis = (!active || !quester_selected).then(|| ui.begin_disabled());
        if ui.button("Stop##quester-win") {
            session.script_stop();
        }
    }
}

fn draw_policy_rail(ui: &Ui, session: &mut Session, account: &str) {
    let (mut wildy, mut tp, mut bf) = {
        let entry = session.quester_ui.for_account_mut(account);
        (
            entry.allow_wilderness,
            entry.allow_teleports,
            entry.allow_bank_fetch,
        )
    };
    let wildy_changed = ui.checkbox("Wilderness##qpol", &mut wildy);
    ui.same_line();
    let tp_changed = ui.checkbox("Teleports##qpol", &mut tp);
    ui.same_line();
    let bf_changed = ui.checkbox("Bank fetch##qpol", &mut bf);
    if wildy_changed {
        commit_bool(session, account, "allow_wilderness", wildy);
        session.quester_ui.for_account_mut(account).allow_wilderness = wildy;
    }
    if tp_changed {
        commit_bool(session, account, "allow_teleports", tp);
        session.quester_ui.for_account_mut(account).allow_teleports = tp;
    }
    if bf_changed {
        commit_bool(session, account, "allow_bank_fetch", bf);
        session.quester_ui.for_account_mut(account).allow_bank_fetch = bf;
    }
}

fn draw_queue_section(ui: &Ui, session: &mut Session, account: &str) {
    let mut queue = session
        .quester_ui
        .for_account_mut(account)
        .queue_draft
        .clone();
    let header = format!("Queue ({})###q-queue", queue.len());
    if ui.collapsing_header(&header, dear_imgui_rs::TreeNodeFlags::DEFAULT_OPEN) {
        let mut changed = draw_queue_rows(ui, &mut queue);
        changed |= draw_quest_picker(ui, session, account, &mut queue);
        if changed {
            session
                .quester_ui
                .for_account_mut(account)
                .queue_draft
                .clone_from(&queue);
            commit_queue(session, account, &queue);
        }
    }
}

fn draw_queue_rows(ui: &Ui, queue: &mut Vec<String>) -> bool {
    if queue.is_empty() {
        ui.text_disabled("(empty queue)");
        return false;
    }
    let mut remove_idx: Option<usize> = None;
    let mut move_up_idx: Option<usize> = None;
    for (idx, id) in queue.iter().enumerate() {
        ui.text(format!("{}. {id}", idx + 1));
        ui.same_line();
        if idx > 0 && ui.small_button(format!("^##qup-{idx}")) {
            move_up_idx = Some(idx);
        }
        if idx > 0 {
            ui.same_line();
        }
        if ui.small_button(format!("x##qrm-{idx}")) {
            remove_idx = Some(idx);
        }
    }
    if let Some(idx) = move_up_idx {
        queue.swap(idx - 1, idx);
        return true;
    }
    if let Some(idx) = remove_idx {
        queue.remove(idx);
        return true;
    }
    if ui.small_button("Clear queue##qclr") {
        queue.clear();
        return true;
    }
    false
}

fn draw_quest_picker(
    ui: &Ui,
    session: &mut Session,
    account: &str,
    queue: &mut Vec<String>,
) -> bool {
    if !ui.collapsing_header("Add Quest###q-add", dear_imgui_rs::TreeNodeFlags::empty()) {
        return false;
    }
    let mut search = session.quester_ui.for_account_mut(account).search.clone();
    ui.set_next_item_width(-1.0);
    if ui
        .input_text("##qsearch", &mut search)
        .hint("Filter quests...")
        .build()
    {
        session
            .quester_ui
            .for_account_mut(account)
            .search
            .clone_from(&search);
    }
    let needle = search.trim().to_ascii_lowercase();
    let mut added = false;
    for (id, display) in available_quester_v2_quests() {
        if !needle.is_empty()
            && !id.to_ascii_lowercase().contains(&needle)
            && !display.to_ascii_lowercase().contains(&needle)
        {
            continue;
        }
        if queue.iter().any(|q| q == &id) {
            continue;
        }
        if ui.small_button(format!("+ {display}##qadd-{id}")) {
            queue.push(id);
            added = true;
        }
    }
    added
}

fn draw_remaining_tasks(ui: &Ui, session: &mut Session, account: &str, view: &QuesterLiveView) {
    if view.remaining_tasks.is_empty() {
        return;
    }
    ui.separator();
    let expanded = ui.collapsing_header(
        format!("Remaining Tasks ({})###q-rem", view.remaining_tasks.len()),
        dear_imgui_rs::TreeNodeFlags::DEFAULT_OPEN,
    );
    session
        .quester_ui
        .for_account_mut(account)
        .remaining_expanded = expanded;
    if !expanded {
        return;
    }
    for (idx, task) in view.remaining_tasks.iter().enumerate() {
        let short = truncate_task_label(task);
        if idx == 0 && view.running {
            ui.text_colored(ACCENT, &short);
        } else {
            ui.text_disabled(&short);
        }
        if short != *task && ui.is_item_hovered() {
            ui.set_item_tooltip(task);
        }
    }
}

fn commit_bool(session: &mut Session, account: &str, key: &str, value: bool) {
    session.set_profile_setting(
        account,
        CardSource::Builtin,
        QUESTER_CARD,
        Path::new(""),
        key,
        Value::Bool(value),
    );
}

fn commit_queue(session: &mut Session, account: &str, queue: &[String]) {
    let arr = queue.iter().cloned().map(Value::String).collect();
    session.set_profile_setting(
        account,
        CardSource::Builtin,
        QUESTER_CARD,
        Path::new(""),
        "quests",
        Value::Array(arr),
    );
}
