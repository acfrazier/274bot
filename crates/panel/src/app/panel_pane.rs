//! The side panel window: title row, loading and fault banners.

use super::*;

/// Right panel: rs2b0t chrome squished into the 330px strip. Vertical scroll
/// only — wrap/clip, never a horizontal bar.
pub(super) fn panel_window(
    ui: &Ui,
    session: &mut Session,
    progress: Option<StartupProgressView>,
) -> Option<Id> {
    ui.window(dock_window_keys().panel.label(session.app_title()))
        .flags(WindowFlags::NO_RESIZE | WindowFlags::NO_COLLAPSE)
        .build(|| panel_window_body(ui, session, progress))
        .flatten()
}

/// The panel window's content: chrome, banners, the ordered section strip,
/// and the dock id the frame records for the opener's focus request.
fn panel_window_body(
    ui: &Ui,
    session: &mut Session,
    progress: Option<StartupProgressView>,
) -> Option<Id> {
    let _width = ui.push_item_width(-1.0);
    let _wrap = ui.push_text_wrap_pos(0.0);
    title_row(ui, session);
    ui.text_colored(TEXT_DIM, crate::build_info::build_line());
    ui.set_item_tooltip(crate::build_info::build_tooltip());
    banner(ui, session, progress);
    capacity_banner(ui, session);
    render_fault_banner(ui);
    login_logout_row(ui, session);
    walkto_button(ui, session);
    slot_config_row(ui, session);
    let order = resolve_heading_order(&session.ui.section_order);
    panel_member_feedback_line(ui, session, &["section_order"]);
    // The log fills the leftover height only when nothing follows it.
    let log_last = !crate::ui_state::panel_section_visible(&session.ui, "parameters")
        && order
            .iter()
            .rev()
            .find(|id| crate::ui_state::panel_section_visible(&session.ui, id))
            .is_some_and(|id| id == "log");
    panel_sections(ui, session, &order, log_last);
    if crate::ui_state::panel_section_visible(&session.ui, "parameters") {
        parameters_section(ui, session);
    }
    let id = ui.get_window_dock_id();
    (id.raw() != 0).then_some(id)
}

/// The ordered section strip: each visible section in heading order. The
/// rail's own cards stand in for resource and fleet while the rail is shown.
fn panel_sections(ui: &Ui, session: &mut Session, order: &[String], log_last: bool) {
    for id in order {
        if !crate::ui_state::panel_section_visible(&session.ui, id) {
            continue;
        }
        match id.as_str() {
            "status" => status_section(ui, session),
            "resource" => {
                // The rail's own resource card is the readout while the
                // rail is shown; with it hidden (single bot, Grid) the
                // strip carries the same sample.
                if !session.rail_shown() {
                    resource_section(ui, session);
                }
            }
            "profile" => profile_section(ui, session),
            "script" => script_section(ui, session),
            "debug" => debug_section(ui, session),
            "log" => log_section(ui, session, log_last),
            // The rail carries the toolbar while it is shown.
            "fleet" if !session.rail_shown() => fleet_section(ui, session),
            _ => {}
        }
    }
}

fn title_row(ui: &Ui, session: &mut Session) {
    ui.text_colored(ACCENT, session.app_title());
    ui.same_line();
    let avail = ui.content_region_avail()[0];
    let (w, stack) = scaled_button_row_layout(ui, avail, 3);
    if !stack {
        let total = w * 3.0 + scale_px(ui, BUTTON_GAP) * 2.0;
        ui.set_cursor_pos_x(ui.cursor_pos()[0] + (avail - total).max(0.0));
    }
    if ui.button_with_size("MultiBox", [w, 0.0]) {
        session.set_multibox(!session.multibox);
    }
    ui.set_item_tooltip(multibox_tooltip(session.multibox));
    if !stack {
        gap_line(ui);
    }
    // Grid is a MultiBox submode: hide the rail, Game pane lays members.
    {
        let _grid_disabled = if !session.multibox {
            Some(ui.begin_disabled())
        } else {
            None
        };
        if ui.button_with_size("Grid", [w, 0.0]) {
            session.set_grid(!session.wall.grid);
        }
        ui.set_item_tooltip(if session.multibox {
            "grid mode — hide rail"
        } else {
            "enable MultiBox first"
        });
    }
    if !stack {
        gap_line(ui);
    }
    if ui.button_with_size("Log", [w, 0.0]) {
        session.open_window(PanelWindow::Log);
    }
    ui.set_item_tooltip("open log in a panel tab");
}

#[derive(Debug, PartialEq, Eq)]
struct LoadingText {
    description: String,
    filled: String,
    empty: String,
    percent: u8,
    caption: String,
}

fn loading_text(phase: ProgressPhase, progress: &ProgressView) -> LoadingText {
    const CELLS: u64 = 20;
    let completed = progress.completed().min(progress.total());
    let percent = if progress.total() == 0 {
        100
    } else {
        ((u128::from(completed) * 100) / u128::from(progress.total())) as u8
    };
    let filled = (u64::from(percent) * CELLS / 100) as usize;
    let description = match (phase, progress.stage()) {
        (ProgressPhase::FinalChecks, ProgressStage::FinalChecks) => {
            ProgressStage::FinalChecks.description().to_string()
        }
        (ProgressPhase::FinalChecks, stage) => {
            format!("Final checks: {}", stage.description())
        }
        (ProgressPhase::Preparing, stage) => stage.description().to_string(),
    };
    let caption = match progress.unit() {
        ProgressUnit::Bytes => {
            format!(
                "{} of {} bytes checked",
                progress.completed(),
                progress.total()
            )
        }
        ProgressUnit::Files => {
            format!(
                "{} of {} files checked",
                progress.completed(),
                progress.total()
            )
        }
        ProgressUnit::Steps => format!(
            "{} of {} steps complete",
            progress.completed(),
            progress.total()
        ),
    };
    LoadingText {
        description,
        filled: "#".repeat(filled),
        empty: "-".repeat(CELLS as usize - filled),
        percent,
        caption,
    }
}

fn loading_banner(ui: &Ui, phase: ProgressPhase, progress: &ProgressView) {
    let text = loading_text(phase, progress);
    ui.text_colored(ACCENT, &text.description);
    ui.text_colored(ACCENT, format!("[{}", text.filled));
    ui.same_line_with_spacing(0.0, 0.0);
    ui.text_disabled(format!("{}] {:>3}%", text.empty, text.percent));
    ui.text_disabled(text.caption);
}

fn capacity_banner(ui: &Ui, session: &Session) {
    if let Some(notice) = session.core.capacity_notice() {
        ui.text_colored(WARN, notice.notice_text());
    }
}

/// Show the latest render-service incident until it is acknowledged. An
/// active consumed-overdue fault remains visible while it still owns the
/// shared workspace, even after acknowledgement.
fn render_fault_banner(ui: &Ui) {
    let faults = frontend_core::surface::render_workspace_stats().faults();
    let Some(fault) = faults.latest() else {
        return;
    };
    let kind = format!("{:?}", fault.kind());
    render_fault_banner_with(
        ui,
        fault.sequence(),
        &kind,
        fault.active(),
        faults.acknowledged_sequence(),
        acknowledge_render_fault_result,
    );
}

/// The fault acknowledgement as the banner draws it: the service error
/// becomes the inline refusal line's text.
fn acknowledge_render_fault_result(sequence: u64) -> Result<(), String> {
    frontend_core::surface::acknowledge_render_fault(sequence).map_err(|error| error.to_string())
}

fn render_fault_banner_with(
    ui: &Ui,
    sequence: u64,
    kind: &str,
    active: bool,
    acknowledged_sequence: u64,
    mut acknowledge: impl FnMut(u64) -> Result<(), String>,
) {
    let unacknowledged = sequence > acknowledged_sequence;
    if !active && !unacknowledged {
        return;
    }

    ui.text_colored(WARN, format!("Render fault #{sequence}: {kind}"));
    if active {
        ui.text_colored(WARN, "The consumed render workspace is still owned.");
    }
    if unacknowledged && ui.button("Clear render fault") {
        if let Err(error) = acknowledge(sequence) {
            ui.text_colored(
                ERROR,
                format!("Could not clear render fault #{sequence}: {error}"),
            );
        }
    }
}

/// The top lines: a panel message first, then the focused bot's current
/// login notice, then (with no panel message) startup progress or the
/// bot's live state. The notice outlives the retry's state changes, so the
/// state line shows under it; when the state line says the same failure,
/// the notice says it once.
pub(super) fn banner(ui: &Ui, session: &Session, progress: Option<StartupProgressView>) {
    let detail = session.core.fleet_view().detail();
    // A shown line is one line of at most `LINE_MAX` characters: the whole
    // text of anything longer is in the log (`frontend_core::notice_line`).
    if let Some(err) = &session.error {
        ui.text_colored(ERROR, frontend_core::notice_line(err));
    }
    if let Some(notice) = detail.and_then(|detail| detail.row().login_notice()) {
        ui.text_colored(ERROR, sentence_case(&frontend_core::notice_line(notice)));
    }
    if session.error.is_some() {
        return;
    }
    if session.profile_preparing() {
        if let Some(progress) = progress {
            loading_banner(ui, progress.phase, &progress.progress);
        } else {
            loading_banner(
                ui,
                ProgressPhase::Preparing,
                &ProgressView::steps(ProgressStage::SelectingServerProfile, 0, 1),
            );
        }
    } else if let Some(detail) = detail {
        // An error state line that says the notice's failure is not repeated.
        if detail.row().login_notice() != Some(detail.state()) {
            slot_banner(ui, detail);
        }
    }
}

/// The selected bot's state line while it is on its way in (with an
/// elapsed timer when one applies), parked, or failing. Nothing while it is
/// in game or not started.
fn slot_banner(ui: &Ui, detail: &frontend_core::SlotDetail) {
    let phase = detail.row().phase();
    if matches!(phase, Phase::Ready | Phase::Offline) {
        return;
    }
    let text = sentence_case(&frontend_core::notice_line(detail.state()));
    if phase.is_error() {
        ui.text_colored(ERROR, &text);
    } else if let Some(since) = detail.since() {
        let elapsed = since.elapsed().as_secs_f64();
        let text = text.trim_end_matches('…');
        ui.text_colored(ACCENT, format!("{text} — {elapsed:.1}s"));
    } else {
        ui.text_colored(ACCENT, &text);
    }
}
