//! Render, capture and global configuration sections of the side panel.

use super::*;
use frontend_core::command::{AccountCommand, FormCommand, ProfileCommand};

/// Selected picker button: amber fill, dark text (illuminated invert).
fn inverted_button(ui: &Ui, label: &str, selected: bool, size: [f32; 2]) -> bool {
    let _b = selected.then(|| ui.push_style_color(StyleColor::Button, ACCENT));
    let _h = selected.then(|| ui.push_style_color(StyleColor::ButtonHovered, ACCENT_HOVER));
    let _a = selected.then(|| ui.push_style_color(StyleColor::ButtonActive, ACCENT));
    let _t = selected.then(|| ui.push_style_color(StyleColor::Text, BG));
    ui.button_with_size(label, size)
}

const MEM_POPUP: &str = "mem-pick";

pub(super) fn memory_relog_button(
    ui: &Ui,
    session: &mut Session,
    notice: frontend_core::MemoryNotice,
) {
    if !notice.can_relog() {
        return;
    }
    if session.focused_memory_relog_warning() {
        ui.text_wrapped("Relog interrupts running or queued script work. Click twice to confirm.");
    }
    let label = if session.mem_relog_armed() {
        "Relog now (confirm interruption)"
    } else {
        "Relog now"
    };
    if ui.button_with_size(label, [0.0, 0.0]) {
        session.request_focused_memory_relog();
    }
}

/// Sticky highmem/lowmem popup (click-away to close), opened by the mem
/// button the same way Teles opens dests.
fn mem_popup(ui: &Ui, session: &mut Session) {
    ui.popup(MEM_POPUP, || mem_popup_body(ui, session));
}

/// The sticky picker body: the highmem/lowmem pair, the next-login note,
/// the focused memory notice's relog button, and the member feedback line.
fn mem_popup_body(ui: &Ui, session: &mut Session) {
    ui.text_disabled("mem");
    let low = session.focused_lowmem();
    if inverted_button(ui, "highmem", !low, [0.0, 0.0]) {
        session.request_focused_lowmem(false);
    }
    gap_line(ui);
    if inverted_button(ui, "lowmem", low, [0.0, 0.0]) {
        session.request_focused_lowmem(true);
    }
    popup_text(ui, frontend_core::MemoryNotice::NEXT_LOGIN_NOTE);
    if let Some(notice) = session.focused_memory_notice().filter(|n| n.differs()) {
        if notice.relog_pending {
            popup_text(ui, notice.notice_text());
        }
        memory_relog_button(ui, session, notice);
    }
    panel_member_feedback_line(ui, session, &["lowmem"]);
}

/// none / GPU / CPU row. Click the mem button (current highmem/lowmem) for
/// the sticky picker, like Teles.
fn raster_picker(ui: &Ui, session: &mut Session) {
    let cur = session.focused_raster();
    let avail = ui.content_region_avail()[0];
    let cells = scaled_button_cells(ui, avail, 3);
    if inverted_button(
        ui,
        "none",
        cur == frontend_core::command::RasterMode::Off,
        [cells[0].0, 0.0],
    ) {
        session.request_focused_raster(frontend_core::command::RasterMode::Off);
    }
    if cells[1].1 {
        gap_line(ui);
    }
    if inverted_button(
        ui,
        "GPU",
        cur == frontend_core::command::RasterMode::Gpu,
        [cells[1].0, 0.0],
    ) {
        session.request_focused_raster(frontend_core::command::RasterMode::Gpu);
    }
    if cells[2].1 {
        gap_line(ui);
    }
    if inverted_button(
        ui,
        "CPU",
        cur == frontend_core::command::RasterMode::Cpu,
        [cells[2].0, 0.0],
    ) {
        session.request_focused_raster(frontend_core::command::RasterMode::Cpu);
    }
    panel_member_feedback_line(ui, session, &["raster"]);
    let mem = if session.focused_lowmem() {
        "lowmem"
    } else {
        "highmem"
    };
    let w = ui.content_region_avail()[0];
    if ui.button_with_size(mem, [w, 0.0]) {
        ui.open_popup(MEM_POPUP);
    }
    ui.set_item_tooltip(
        "Queue highmem / lowmem for the next login. Textures, tabs and sound stay unchanged until then. Relog now is offered in the picker and status.",
    );
    panel_member_feedback_line(ui, session, &["lowmem"]);
    mem_popup(ui, session);
}

/// General config collapsible row: orange title, black strip, orange border
/// and expand arrow (not the profile combo chip).
pub(super) fn config_section(
    ui: &Ui,
    session: &mut Session,
    id: &str,
    body: impl FnOnce(&Ui, &mut Session),
) {
    let closed = session
        .ui
        .config_collapsed
        .get(id)
        .copied()
        .unwrap_or(false);
    let desired = !closed;
    ui.set_next_item_open(desired);
    let accent = session.ui.chrome.accent_rgba();
    let bg_deep = session.ui.chrome.bg_deep_rgba();
    let open = {
        let _border_sz = ui.push_style_var(StyleVar::FrameBorderSize(scale_px(ui, 1.0)));
        let _text = ui.push_style_color(StyleColor::Text, accent);
        let _header = ui.push_style_color(StyleColor::Header, bg_deep);
        let _header_h = ui.push_style_color(StyleColor::HeaderHovered, bg_deep);
        let _header_a = ui.push_style_color(StyleColor::HeaderActive, bg_deep);
        let _border = ui.push_style_color(StyleColor::Border, accent);
        ui.collapsing_header(id, TreeNodeFlags::FRAME_PADDING)
    };
    if open != desired {
        session.ui.config_collapsed.insert(id.to_string(), !open);
        let _ = session.persist_panel_member(
            &["config_collapsed", id],
            Some(serde_json::Value::Bool(!open)),
        );
    }
    panel_member_feedback_line(ui, session, &["config_collapsed", id]);
    if open {
        body(ui, session);
    }
}

/// One line under a saved setting's control: "Saving…" while its write is
/// pending, the retained failure in the error colour when it failed, and
/// nothing once it is saved. The core holds the state, so a window that was
/// closed and reopened shows it again; the failure leaves when an action on
/// the setting resolves it, or by itself after the error timeout.
pub(crate) fn setting_feedback_line(ui: &Ui, session: &Session, setting: Setting) {
    match session.core.setting_status(setting) {
        SettingStatus::Saved => {}
        SettingStatus::Pending => saving_line(ui, session),
        SettingStatus::Failed(text) => {
            let _color = ui.push_style_color(StyleColor::Text, session.ui.chrome.error_rgba());
            ui.text_wrapped(text);
        }
    }
}

/// [`setting_feedback_line`] for a panel-owned setting whose members lie
/// under `prefix` (the write that failed names its member path): "Saving…"
/// while a request of the setting is pending, and the retained failure in the
/// error colour. A new write of the member is the action that resolves the
/// failure; it leaves by itself after the error timeout.
pub(crate) fn panel_member_feedback_line(ui: &Ui, session: &Session, prefix: &[&str]) {
    if session.panel_member_pending(prefix) {
        saving_line(ui, session);
    }
    if let Some(text) = session.panel_member_error(prefix) {
        let _color = ui.push_style_color(StyleColor::Text, session.ui.chrome.error_rgba());
        ui.text_wrapped(text);
    }
}

/// "Saving…", and on a second line why the save is waiting while it is (a
/// reader holding the preferences WAL, another process's lock).
fn saving_line(ui: &Ui, session: &Session) {
    ui.text_disabled("Saving…");
    if let Some(cause) = session.core.preference_wait_cause() {
        ui.text_wrapped(cause);
    }
}

/// [`panel_member_feedback_line`] for a rail tile's or Grid cell's preview
/// fold, drawn under the tile's cap inside the tile: from `x`, wrapped at
/// `x + width` (window coordinates). Draws nothing, and moves nothing, while
/// the fold has no pending write and no failure.
pub(crate) fn rail_preview_feedback_line(
    ui: &Ui,
    session: &Session,
    name: &str,
    x: f32,
    width: f32,
) {
    let path = ["rail_preview", name];
    if !session.panel_member_pending(&path) && session.panel_member_error(&path).is_none() {
        return;
    }
    ui.set_cursor_pos([x, ui.cursor_pos()[1]]);
    let _wrap = ui.push_text_wrap_pos(x + width);
    ui.group(|| panel_member_feedback_line(ui, session, &path));
}

/// Persistent terminal server refusal explanation drawn under a rail tile's or
/// Grid cell's cap (focused or unselected, expanded or collapsed preview).
/// Draws nothing while the slot is not held by a server refusal.
pub(crate) fn rail_refusal_line(ui: &Ui, row: &FleetRow, x: f32, width: f32) {
    let Some(refusal) = row.login_refusal() else {
        return;
    };
    ui.set_cursor_pos([x, ui.cursor_pos()[1]]);
    let _wrap = ui.push_text_wrap_pos(x + width);
    ui.text_colored(ERROR, refusal.explanation());
}

/// General config row: the global "Start fights with players" setting
/// (`pvp.start_fights`), shared with the TUI. It is off by default; bots always
/// fight back when a player attacks them.
fn pvp_start_fights_row(ui: &Ui, session: &mut Session) {
    session.follow_pvp_start_fights();
    let mut on = session.pvp_start_fights.shown();
    if ui.checkbox(frontend_core::START_FIGHTS_LABEL, &mut on) {
        session.set_pvp_start_fights(on);
    }
    ui.set_item_tooltip(frontend_core::START_FIGHTS_NOTE);
    ui.text_wrapped(frontend_core::START_FIGHTS_NOTE);
}

fn friendly_targets_section(ui: &Ui, session: &mut Session) {
    let cfg = session.core.friendly_target_config();
    let mut treat_vault = session
        .setting_drafts
        .treat_vault_friendly
        .unwrap_or_else(|| cfg.treat_vault_profiles_as_friendly());
    if ui.checkbox(frontend_core::TREAT_VAULT_FRIENDLY_LABEL, &mut treat_vault) {
        session.set_treat_vault_friendly(treat_vault);
    }
    ui.set_item_tooltip(frontend_core::TREAT_VAULT_FRIENDLY_NOTE);
    ui.text_wrapped(frontend_core::TREAT_VAULT_FRIENDLY_NOTE);
    friendly_extra_names_ui(ui, session, cfg.extra_friendly_names());
    setting_feedback_line(ui, session, Setting::FriendlyTargets);
}

fn friendly_extra_names_ui(ui: &Ui, session: &mut Session, names: &[String]) {
    ui.text(frontend_core::EXTRA_FRIENDLY_LABEL);
    let submitted = ui
        .input_text(
            "##extra-friendly-name",
            &mut session.setting_drafts.friendly_name_edit,
        )
        .hint("character name")
        .enter_returns_true(true)
        .build();
    ui.same_line();
    if ui.button("Add##extra-friendly") || submitted {
        let draft = session.setting_drafts.friendly_name_edit.trim().to_owned();
        if !draft.is_empty() {
            session.add_extra_friendly_name(draft);
        }
    }
    for name in names {
        let label = format!("× {name}##rm-friendly-{name}");
        if ui.small_button(&label) {
            session.remove_extra_friendly_name(name);
            break;
        }
    }
}

fn global_capture_section(ui: &Ui, session: &mut Session) {
    let on = session.draw_shown(DrawSwitch::CaptureInput);
    let mut cur = on;
    if ui.checkbox("capture input", &mut cur) {
        session.set_capture(cur);
    }
    setting_feedback_line(ui, session, Setting::Draw(DrawSwitch::CaptureInput));
    ui.text_wrapped(if on {
        "the focused grid/Game member; at most one keyboard. Does not raise fps."
    } else {
        "watch-only; no input work"
    });
}

/// The combat-engine selector: the legacy state machine or a neural policy, with the policy
/// file path while the neural engine is selected.
fn combat_engine_section(ui: &Ui, session: &mut Session) {
    use frontend_core::CombatEngineMode;

    let saved = session.core.combat_engine_preference();
    let shown = session
        .setting_drafts
        .combat_engine
        .clone()
        .unwrap_or(saved);
    ui.text(frontend_core::COMBAT_ENGINE_LABEL);
    ui.set_next_item_width(-1.0);
    let neural_available = frontend_core::neural_combat_available();
    if let Some(_open) = ui.begin_combo(
        "##combat_engine",
        frontend_core::engine_mode_label(shown.mode),
    ) {
        for mode in [CombatEngineMode::Legacy, CombatEngineMode::NeuralPolicy] {
            let selected = mode == shown.mode;
            let _disabled = (mode == CombatEngineMode::NeuralPolicy && !neural_available)
                .then(|| ui.begin_disabled());
            if ui
                .selectable_config(frontend_core::engine_mode_label(mode))
                .selected(selected)
                .build()
                && !selected
            {
                session.set_combat_engine(frontend_core::CombatEnginePreference {
                    mode,
                    neural_policy_path: shown.neural_policy_path.clone(),
                });
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    if !neural_available {
        ui.text_wrapped(frontend_core::NEURAL_UNAVAILABLE_NOTE);
    }
    if shown.mode == CombatEngineMode::NeuralPolicy {
        combat_policy_path_field(ui, session, &shown);
    }
    setting_feedback_line(ui, session, Setting::CombatEngine);
}

/// The `.rlg` policy path field: typing is kept locally and saved on Enter or when the field
/// loses focus after an edit.
fn combat_policy_path_field(
    ui: &Ui,
    session: &mut Session,
    shown: &frontend_core::CombatEnginePreference,
) {
    ui.text(frontend_core::NEURAL_POLICY_PATH_LABEL);
    if !session.setting_drafts.combat_policy_path_dirty
        && session.setting_drafts.combat_policy_path_edit != shown.neural_policy_path
    {
        session
            .setting_drafts
            .combat_policy_path_edit
            .clone_from(&shown.neural_policy_path);
    }
    ui.set_next_item_width(-1.0);
    let entered = ui
        .input_text(
            "##combat_policy_path",
            &mut session.setting_drafts.combat_policy_path_edit,
        )
        .hint(frontend_core::NEURAL_POLICY_PATH_HINT)
        .enter_returns_true(true)
        .build();
    if ui.is_item_edited() {
        session.setting_drafts.combat_policy_path_dirty = true;
    }
    let committed = entered || ui.is_item_deactivated_after_edit();
    if committed && session.setting_drafts.combat_policy_path_dirty {
        let path = session
            .setting_drafts
            .combat_policy_path_edit
            .trim()
            .to_owned();
        session.set_combat_engine(frontend_core::CombatEnginePreference {
            mode: shown.mode,
            neural_policy_path: path,
        });
    }
    for (index, (label, key)) in [
        (
            frontend_core::BUNDLED_PVE_LABEL,
            frontend_core::BUNDLED_PVE_POLICY,
        ),
        (
            frontend_core::BUNDLED_PVP_LABEL,
            frontend_core::BUNDLED_PVP_POLICY,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            ui.same_line();
        }
        if ui.small_button(label) && shown.neural_policy_path.trim() != key {
            session.set_combat_engine(frontend_core::CombatEnginePreference {
                mode: shown.mode,
                neural_policy_path: key.to_owned(),
            });
        }
    }
}

fn panel_heading_toggles(ui: &Ui, session: &mut Session) {
    for id in crate::ui_state::PANEL_SECTION_IDS {
        let mut visible = crate::ui_state::panel_section_visible(&session.ui, id);
        if ui.checkbox(*id, &mut visible) {
            crate::ui_state::set_panel_section_visible(&mut session.ui, id, visible);
            let value = serde_json::Value::Bool(visible);
            if *id == "parameters" {
                let _ = session.persist_panel_member(&["show_parameters_rail"], Some(value));
            } else {
                let _ = session.persist_panel_member(&["panel_sections", id], Some(value));
            }
        }
    }
    panel_member_feedback_line(ui, session, &["panel_sections"]);
    panel_member_feedback_line(ui, session, &["show_parameters_rail"]);
    ui.spacing();
    let mut chrome = session.ui.chrome.clone();
    let mut changed = false;
    changed |= chrome_color_field(ui, "accent", &mut chrome.accent);
    changed |= chrome_color_field(ui, "accent hover", &mut chrome.accent_hover);
    changed |= chrome_color_field(ui, "bg", &mut chrome.bg);
    changed |= chrome_color_field(ui, "bg deep", &mut chrome.bg_deep);
    changed |= chrome_color_field(ui, "text", &mut chrome.text);
    changed |= chrome_color_field(ui, "text dim", &mut chrome.text_dim);
    changed |= chrome_color_field(ui, "frame", &mut chrome.frame);
    changed |= chrome_color_field(ui, "hover fill", &mut chrome.hover_fill);
    changed |= chrome_color_field(ui, "active fill", &mut chrome.active_fill);
    changed |= chrome_color_field(ui, "border", &mut chrome.border);
    changed |= chrome_color_field(ui, "warn", &mut chrome.warn);
    changed |= chrome_color_field(ui, "error", &mut chrome.error);
    changed |= chrome_color_field(ui, "green", &mut chrome.green);
    if changed {
        commit_chrome(session, chrome);
    }
    panel_member_feedback_line(ui, session, &["chrome"]);
}

/// Commit edited panel colours: each changed colour is its own member save.
/// The view takes the colours before the saves are submitted, so a save that
/// fails at once (a refused store) puts the saved colour back with its
/// reason.
fn commit_chrome(session: &mut Session, chrome: crate::theme::ChromeColors) {
    let before = std::mem::replace(&mut session.ui.chrome, chrome.clone());
    macro_rules! persist_chrome_member {
        ($field:ident) => {
            if before.$field != chrome.$field {
                let _ = session
                    .persist_panel_serializable(&["chrome", stringify!($field)], &chrome.$field);
            }
        };
    }
    persist_chrome_member!(accent);
    persist_chrome_member!(accent_hover);
    persist_chrome_member!(bg);
    persist_chrome_member!(bg_deep);
    persist_chrome_member!(text);
    persist_chrome_member!(text_dim);
    persist_chrome_member!(frame);
    persist_chrome_member!(hover_fill);
    persist_chrome_member!(active_fill);
    persist_chrome_member!(border);
    persist_chrome_member!(warn);
    persist_chrome_member!(error);
    persist_chrome_member!(green);
}

fn chrome_color_field(ui: &Ui, label: &str, color: &mut String) -> bool {
    let [r, g, b] = crate::nav_settings::parse_html_color(color, [0xff, 0xb0, 0x00]);
    let mut rgb = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
    ui.set_next_item_width(scale_px(ui, 148.0));
    let edited = ui
        .color_edit3_config(format!("{label}##chrome-color-{label}"), &mut rgb)
        .display_mode(ColorDisplayMode::Hex)
        .build();
    if edited {
        *color = format!(
            "#{:02X}{:02X}{:02X}",
            (rgb[0] * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb[1] * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb[2] * 255.0).round().clamp(0.0, 255.0) as u8
        );
    }
    edited
}

/// The preferences' state at the top of a settings window: why they did
/// not load (path, cause, remedy) while they are refused, else
/// "Loading preferences…" until they are read, else "Saving
/// preferences…" while a save is in flight.
pub(super) fn preferences_state_line(ui: &Ui, session: &Session) {
    if let Some(refusal) = session.preferences_refused() {
        ui.text_colored(session.ui.chrome.error_rgba(), "Preferences not loaded:");
        ui.text_wrapped(refusal);
    } else if !session.panel_preferences_ready() {
        ui.text_disabled("Loading preferences…");
    } else if session.preferences_pending() {
        ui.text_disabled("Saving preferences…");
    }
}

pub(super) fn global_config_section(ui: &Ui, session: &mut Session) {
    preferences_state_line(ui, session);
    if let Some(failure) = session.panel_preference_write_error() {
        ui.text_colored(session.ui.chrome.error_rgba(), failure.heading());
        ui.text_wrapped(failure.text);
    }
    ui.spacing();
    ui.text_colored([1.0, 1.0, 1.0, 1.0], "Server:");
    {
        let _color = ui.push_style_color(StyleColor::Text, session.ui.chrome.accent_rgba());
        ui.text_wrapped(session.server_label());
    }
    if session.profile_bound() {
        ui.text_disabled("revision fixed for this session");
    } else {
        server_revision_combo(ui, session);
    }
    session_slot_row(ui, session);
    global_capture_section(ui, session);
    crate::log_pane::session_log_row(ui, session);
}

/// Combat config body: PvP, friendly targets and the combat engine.
pub(super) fn combat_config_section(ui: &Ui, session: &mut Session) {
    pvp_start_fights_row(ui, session);
    friendly_targets_section(ui, session);
    combat_engine_section(ui, session);
}

/// Render config body: viewport residency, frame cadence and the raster picker.
pub(super) fn render_config_section(ui: &Ui, session: &mut Session) {
    viewport_residency_row(ui, session);
    cadence_rows(ui, session);
    slot_render_section(ui, session);
}

/// Panel config body: which panel sections show, and the panel colours.
pub(super) fn panel_config_section(ui: &Ui, session: &mut Session) {
    panel_heading_toggles(ui, session);
}

/// The Session row: the focused slot's name in the accent colour.
fn session_slot_row(ui: &Ui, session: &mut Session) {
    ui.spacing();
    ui.text_colored(session.ui.chrome.accent_rgba(), "Session");
    ui.text_colored([1.0, 1.0, 1.0, 1.0], "Slot:");
    ui.same_line();
    let slot = session.focused_name().unwrap_or_else(|| "—".into());
    ui.text_colored(session.ui.chrome.accent_rgba(), slot);
}

/// The pre-session revision picker: the combo over the known revisions and
/// its restart note.
fn server_revision_combo(ui: &Ui, session: &mut Session) {
    let revision_preview = session
        .revision_choice_label()
        .unwrap_or_else(|error| format!("invalid: {error}"));
    ui.text("Revision before session");
    ui.set_next_item_width(-1.0);
    if let Some(_open) = ui.begin_combo("##session_revision", &revision_preview) {
        for revision in [274_u16, 289, 377] {
            let selected = revision_preview == revision.to_string();
            if ui
                .selectable_config(revision.to_string())
                .selected(selected)
                .build()
            {
                session.error = session.set_server_revision(revision).err();
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    ui.text_wrapped(
        "Restart to apply a revision change; explicit CLI/environment selection still wins.",
    );
    panel_member_feedback_line(ui, session, &["server_revision"]);
}

/// Selector for how 3D viewport worlds and render heads stay resident across slots.
fn viewport_residency_row(ui: &Ui, session: &mut Session) {
    let current = session.viewport_residency_shown();
    ui.text("Viewport residency");
    ui.set_next_item_width(-1.0);
    if let Some(_open) = ui.begin_combo("##viewport_residency", current.label()) {
        for choice in frontend_core::ViewportResidency::CHOICES {
            let selected = choice == current;
            if ui
                .selectable_config(choice.label())
                .selected(selected)
                .build()
                && !selected
            {
                session.set_viewport_residency(choice);
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    setting_feedback_line(ui, session, Setting::ViewportResidency);
    ui.text_wrapped(current.summary());
}

/// The cadence rows: focused 50 fps, other slots 50 fps (rail & Grid),
/// only-render-focused, and the live run's ephemeral full-rate override.
fn cadence_rows(ui: &Ui, session: &mut Session) {
    let mut focused_50 = session.draw_shown(DrawSwitch::FocusedFullRate);
    if ui.checkbox("focused 50 fps", &mut focused_50) {
        session.set_focused_50(focused_50);
    }
    setting_feedback_line(ui, session, Setting::Draw(DrawSwitch::FocusedFullRate));
    ui.text_wrapped(
        "Focused slot only (single-bot view or the focused Grid/rail slot; 1 fps watch mode when off).",
    );
    let mut other_slots_50 = session.draw_shown(DrawSwitch::SidecarFullRate);
    if ui.checkbox("other slots 50 fps", &mut other_slots_50) {
        session.set_sidecar_50(other_slots_50);
    }
    setting_feedback_line(ui, session, Setting::Draw(DrawSwitch::SidecarFullRate));
    ui.text_wrapped("Unfocused MultiBox rail and Grid slots (1 fps watch mode when off).");
    let current = session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .only_render_selected;
    let mut only = current;
    if ui.checkbox("only render focused", &mut only) {
        only_render_selected_clicked(session, only);
    }
    #[cfg(feature = "live-harness")]
    if session.core.live_runner().status().is_some() {
        let mut full = session
            .focus
            .lock()
            .expect("focus lock is never poisoned")
            .live_full_rate;
        if ui.checkbox("full rate (this run)", &mut full) {
            session.set_live_full_rate(full);
        }
        ui.text_wrapped("every drawing slot at 50 fps; ephemeral for this run only");
    }
}

/// rendering: none/GPU/CPU picker; `set_draw` is applied by the slot
/// threads from the shared focus on every frame.
pub(super) fn slot_render_section(ui: &Ui, session: &mut Session) {
    ui.text_wrapped("Game pane only. GPU↔CPU reattaches the renderer without a logout. Memory mode is queued for the next login; textures, tabs and sound stay unchanged until then.");
    raster_picker(ui, session);
}

/// What the profile's auto-login does (`SlotArm::new(uid, auto_login)` arms
/// the login on spawn; a login keeps it armed for a disconnect; an active
/// script wants the login regardless).
const AUTO_LOGIN_TOOLTIP: &str = "Log in as soon as this bot starts (after unlocking the vault or loading the profile), and log back in after a disconnect. Off: the bot waits at the login screen until you press Log in; a running script still logs in.";

pub(super) fn slot_capture_section(ui: &Ui, session: &mut Session) {
    auto_login_row(ui, session);
    world_combo(ui, session);
    ui.text_wrapped("this profile; handshake on spawn unless latched out");
}

/// The auto-login toggle: writing the draft also submits SetAutoLogin to
/// the profile target when one is set, then saves the settings draft.
fn auto_login_row(ui: &Ui, session: &mut Session) {
    let mut auto_cur = session.profile_editor.draft().settings().auto_login();
    let toggled = ui.checkbox("Log in automatically", &mut auto_cur);
    ui.set_item_tooltip(AUTO_LOGIN_TOOLTIP);
    if !toggled {
        return;
    }
    *session
        .profile_editor
        .draft_mut()
        .settings_mut()
        .auto_login_mut() = auto_cur;
    if let Some(name) = session
        .profile_editor
        .target()
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
    {
        if let Some(submitted) = session.submit(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetAutoLogin(
                auto_cur,
            ))),
            Targets::Profile(&name),
        ) {
            session.error = session
                .core
                .command_failure(submitted.request())
                .map(|reason| reason.to_string());
        }
    }
    let _ = session.submit(
        OperatorCommand::Profile(ProfileCommand::Form(FormCommand::EditProfileDraft(
            frontend_core::command::ProfileDraftField::Settings,
        ))),
        Targets::Application,
    );
}

/// The world combo for the next slot start: auto, or a public world number.
/// A pick writes the draft and saves it.
fn world_combo(ui: &Ui, session: &mut Session) {
    let mut world_changed = false;
    if let Some(worlds) = session
        .launcher
        .bound()
        .and_then(|p| p.public_world_numbers())
    {
        let preview = world_preview(session);
        ui.text_disabled("world (next slot start)");
        ui.set_next_item_width(-1.0);
        if let Some(_open) = ui.begin_combo("##account-world", &preview) {
            if ui
                .selectable_config("auto")
                .selected(session.profile_editor.draft().settings().world().is_none())
                .build()
            {
                *session
                    .profile_editor
                    .draft_mut()
                    .settings_mut()
                    .world_mut() = None;
                world_changed = true;
            }
            for number in worlds {
                let label = format!("w{number}");
                if ui
                    .selectable_config(&label)
                    .selected(session.profile_editor.draft().settings().world() == Some(number))
                    .build()
                {
                    *session
                        .profile_editor
                        .draft_mut()
                        .settings_mut()
                        .world_mut() = Some(number);
                    world_changed = true;
                }
            }
        }
    }
    if world_changed {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Form(FormCommand::EditProfileDraft(
                frontend_core::command::ProfileDraftField::Settings,
            ))),
            Targets::Application,
        );
    }
}

/// The world combo's preview label: the current world as `w<number>`, or
/// auto when none is set.
fn world_preview(session: &Session) -> String {
    session
        .profile_editor
        .draft()
        .settings()
        .world()
        .map_or_else(|| "auto".to_string(), |number| format!("w{number}"))
}
