//! The settings popup rows' text: what each row shows, with its selection
//! marker, built once per frame from the pane and its row context.

use frontend_core::quester_paths::{LOAD_PATHS_LABEL, RELOAD_PATHS_LABEL};
use frontend_core::MemoryNotice;

use super::rows::{RowGroup, SETTINGS_ROWS};
use super::{SettingsPane, SettingsRow};

/// Everything the row drawing reads, bundled to keep the draw helpers'
/// signatures short.
pub(super) struct RowContext {
    pub(super) danger_level: frontend_core::DangerLevel,
    selected_row: SettingsRow,
    path_folder: String,
    paths_enabled: bool,
    reload: String,
    folder_hint: &'static str,
    pub(super) event_key: &'static str,
    pub(super) event_label: &'static str,
    event_policy: &'static str,
    pub(super) memory_note: &'static str,
}

/// The scalars the rows and the notice column read off the pane.
pub(super) fn row_context(pane: &SettingsPane<'_>) -> RowContext {
    let danger_level = pane.nav.danger_level();
    let selected_row = pane.state.row;
    let path_folder = pane
        .quester_paths
        .as_deref()
        .map(|paths| paths.folder().display().to_string())
        .unwrap_or_else(|| "unavailable".into());
    let paths_enabled = pane
        .quester_paths
        .as_deref()
        .is_some_and(|paths| paths.enabled());
    let reload = if pane.quester_paths_reloading {
        format!("{} (reloading…)", RELOAD_PATHS_LABEL)
    } else {
        RELOAD_PATHS_LABEL.to_string()
    };
    let folder_hint = if pane.state.folder_editing {
        " [type path; Enter/Esc done]"
    } else {
        " [Enter edit]"
    };
    let event_index = pane.state.random_event_index % frontend_core::GUARDIAN_EVENTS.len();
    let (event_key, event_label) = frontend_core::GUARDIAN_EVENTS[event_index];
    let event_policy = pane.settings.random_event_policy(event_key).label();
    let memory_note = pane
        .memory
        .filter(|n| n.differs())
        .map_or(MemoryNotice::NEXT_LOGIN_NOTE, |n| n.notice_text());
    RowContext {
        danger_level,
        selected_row,
        path_folder,
        paths_enabled,
        reload,
        folder_hint,
        event_key,
        event_label,
        event_policy,
        memory_note,
    }
}

fn format_combat_engine_row(mark: &str, pane: &SettingsPane<'_>) -> String {
    use frontend_core::CombatEngineMode;

    let Some(engine) = pane.combat_engine.as_deref() else {
        return format!("{mark}{}: unavailable", frontend_core::COMBAT_ENGINE_LABEL);
    };
    if pane.state.combat_path_editing {
        return format!(
            "{mark}{}: {}▍ [Enter/Esc: done]",
            frontend_core::NEURAL_POLICY_PATH_LABEL,
            engine.neural_policy_path
        );
    }
    let label = frontend_core::engine_mode_label(engine.mode);
    match engine.mode {
        CombatEngineMode::Legacy if frontend_core::neural_combat_available() => format!(
            "{mark}{}: {label} [Enter: switch to neural]",
            frontend_core::COMBAT_ENGINE_LABEL
        ),
        CombatEngineMode::Legacy => format!(
            "{mark}{}: {label} ({})",
            frontend_core::COMBAT_ENGINE_LABEL,
            frontend_core::NEURAL_UNAVAILABLE_NOTE
        ),
        CombatEngineMode::NeuralPolicy => {
            let path = if engine.neural_policy_path.is_empty() {
                frontend_core::NEURAL_POLICY_PATH_HINT
            } else {
                engine.neural_policy_path.as_str()
            };
            format!(
                "{mark}{}: {label}, {path} [Enter: switch to legacy · e: edit path]",
                frontend_core::COMBAT_ENGINE_LABEL
            )
        }
    }
}

/// The rows' text, each with its selection marker, in drawing order.
pub(super) fn row_texts(pane: &SettingsPane<'_>, ctx: &RowContext) -> [String; SettingsRow::COUNT] {
    std::array::from_fn(|index| {
        let row = SETTINGS_ROWS[index].row;
        let mark = if row == ctx.selected_row { "> " } else { "  " };
        row_text(row, mark, pane, ctx)
    })
}

fn row_text(row: SettingsRow, mark: &str, pane: &SettingsPane<'_>, ctx: &RowContext) -> String {
    match row.spec().group {
        RowGroup::Profile => profile_text(row, mark, pane),
        RowGroup::Event if row == SettingsRow::Event => format!("{mark}event: {}", ctx.event_label),
        RowGroup::Event => format!("{mark}event policy: {}", ctx.event_policy),
        RowGroup::Walk => walk_text(row, mark, pane, ctx),
        RowGroup::Shared => shared_text(row, mark, pane),
        RowGroup::Survival => survival_text(row, mark, pane),
        RowGroup::Quester => quester_text(row, mark, ctx),
        RowGroup::Optional => optional_text(row, mark, pane),
    }
}

fn profile_text(row: SettingsRow, mark: &str, pane: &SettingsPane<'_>) -> String {
    match row {
        SettingsRow::RandomEvents => {
            format!("{mark}random events: {}", pane.settings.random_events())
        }
        SettingsRow::LampSkill => format!("{mark}lamp skill: {}", pane.settings.lamp_skill()),
        _ => format!("{mark}lamp auto: {}", pane.settings.lamp_auto()),
    }
}

fn walk_text(row: SettingsRow, mark: &str, pane: &SettingsPane<'_>, ctx: &RowContext) -> String {
    let global = |index: usize| frontend_core::GLOBAL_PERMISSION_LABELS[index].1;
    let prereq = |index: usize| frontend_core::PREREQ_PERMISSION_LABELS[index].1;
    match row {
        SettingsRow::Teleports => format!("{mark}{}: {}", global(0), pane.nav.allow_teleports()),
        SettingsRow::Wilderness => {
            format!("{mark}{}: {}", global(1), pane.nav.allow_wilderness())
        }
        SettingsRow::BankFetch => format!(
            "{mark}{}: {} · {}",
            global(2),
            pane.nav.allow_bank_fetch(),
            frontend_core::BANK_FETCH_PERMISSION_SCOPE
        ),
        SettingsRow::DangerZones => [
            mark,
            global(3),
            ": ",
            ctx.danger_level.label(),
            " — ",
            frontend_core::danger_routing_tooltip(ctx.danger_level),
        ]
        .concat(),
        SettingsRow::PrereqDialogue => {
            format!("{mark}{}: {}", prereq(0), pane.nav.allow_prereq_dialogue())
        }
        _ => format!("{mark}{}: {}", prereq(1), pane.nav.allow_quest_start()),
    }
}

fn shared_text(row: SettingsRow, mark: &str, pane: &SettingsPane<'_>) -> String {
    if row == SettingsRow::ManualWalkPause {
        let pause = pane
            .pause_script_on_manual_walk_abort
            .as_deref()
            .copied()
            .unwrap_or(true);
        return format!("{mark}Pause script on manual movement: {pause}");
    }
    format!("{mark}map bake: {}", pane.map_bake.as_str())
}

fn survival_text(row: SettingsRow, mark: &str, pane: &SettingsPane<'_>) -> String {
    if row == SettingsRow::Memory {
        return format!(
            "{mark}memory: {}",
            MemoryNotice::status_text(pane.settings.lowmem(), pane.memory)
        );
    }
    format!(
        "{mark}cure poison: {}",
        pane.settings.survival().cure_poison().label()
    )
}

fn quester_text(row: SettingsRow, mark: &str, ctx: &RowContext) -> String {
    match row {
        SettingsRow::PathsEnabled => format!("{mark}{LOAD_PATHS_LABEL}: {}", ctx.paths_enabled),
        SettingsRow::PathsFolder => {
            format!("{mark}Paths folder: {}{}", ctx.path_folder, ctx.folder_hint)
        }
        _ => format!("{mark}{}", ctx.reload),
    }
}

fn optional_text(row: SettingsRow, mark: &str, pane: &SettingsPane<'_>) -> String {
    match row {
        SettingsRow::StartFights => format!(
            "{mark}{}: {}",
            frontend_core::START_FIGHTS_LABEL,
            pane.pvp_start_fights
                .as_deref()
                .is_some_and(frontend_core::PvpSettingView::shown)
        ),
        SettingsRow::CombatEngine => format_combat_engine_row(mark, pane),
        SettingsRow::ViewportResidency => [
            mark,
            "viewport residency: ",
            pane.viewport_residency
                .as_deref()
                .copied()
                .unwrap_or_default()
                .label(),
        ]
        .concat(),
        SettingsRow::TreatVaultFriendly => format!(
            "{mark}{}: {}",
            frontend_core::TREAT_VAULT_FRIENDLY_LABEL,
            pane.friendly_targets
                .as_deref()
                .is_none_or(|cfg| cfg.treat_vault_profiles_as_friendly())
        ),
        _ => format_extra_friendly_row(mark, pane),
    }
}

fn format_extra_friendly_row(mark: &str, pane: &SettingsPane<'_>) -> String {
    if pane.state.friendly_editing {
        let typed = pane.friendly_edit_buf.as_deref().map_or("", String::as_str);
        return format!(
            "{mark}{}: {typed}▍ [Enter: add · Esc: cancel]",
            frontend_core::EXTRA_FRIENDLY_LABEL
        );
    }
    let list = pane
        .friendly_targets
        .as_deref()
        .map(|cfg| cfg.extra_friendly_names())
        .unwrap_or(&[]);
    let summary = if list.is_empty() {
        "none".to_owned()
    } else {
        list.join(", ")
    };
    format!(
        "{mark}{}: {summary} [Enter: add · Backspace: remove last]",
        frontend_core::EXTRA_FRIENDLY_LABEL
    )
}
