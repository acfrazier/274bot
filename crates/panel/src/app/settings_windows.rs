//! Settings and debug-panel windows and per-slot random-event, clue and survival sections.

use super::*;
use frontend_core::command::{AccountCommand, FormCommand, ProfileCommand};

pub(super) fn settings_window(ui: &Ui, session: &mut Session) {
    if !session.global_settings_open {
        return;
    }
    let mut open = true;
    let panel_class = panel_window_class();
    ui.set_next_window_class(&panel_class);
    let focus = session.take_window_focus(PanelWindow::GeneralConfig);
    ui.window(&dock_window_keys().general)
        .focused(focus)
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .size(
            scale_size(ui, [PANEL_WIDTH, 480.0]),
            Condition::FirstUseEver,
        )
        .size_constraints(
            scale_size(ui, [280.0, 80.0]),
            [f32::MAX, scale_px(ui, 720.0)],
        )
        .build(|| settings_window_body(ui, session));
    session.global_settings_open = open;
}

/// The settings window body: the Global, Combat, Render and Panel config sections.
fn settings_window_body(ui: &Ui, session: &mut Session) {
    config_section(ui, session, "Global", global_config_section);
    ui.spacing();
    config_section(ui, session, "Combat", combat_config_section);
    ui.spacing();
    config_section(ui, session, "Render", render_config_section);
    ui.spacing();
    config_section(ui, session, "Panel", panel_config_section);
}

pub(super) fn debug_panel_window(ui: &Ui, session: &mut Session) {
    if !session.debug_panel_open || !session.debug_ui() {
        session.release_debug_catalog();
        return;
    }
    let mut open = true;
    ui.set_next_window_class(&panel_window_class());
    let focus = session.take_window_focus(PanelWindow::Debug);
    ui.window(&dock_window_keys().debug)
        .focused(focus)
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .size(
            scale_size(ui, [PANEL_WIDTH, 480.0]),
            Condition::FirstUseEver,
        )
        .build(|| {
            crate::debug_panel::draw(ui, session);
            if std::mem::take(&mut session.debug_open_teleports) {
                ui.open_popup("##debug-teles");
            }
            debug_teleports_popup(ui, session);
        });
    session.debug_panel_open = open;
    if !open {
        session.release_debug_catalog();
    }
}

/// Profile-global clue traversal partner. Follows the account across every script; saved by Save.
pub(super) fn slot_clue_section(ui: &Ui, session: &mut Session) {
    ui.text_disabled("clue duel partner");
    ui.set_next_item_width(-1.0);
    if ui
        .input_text(
            "##clue-duel-partner",
            session
                .profile_editor
                .draft_mut()
                .settings_mut()
                .clue_duel_partner_mut(),
        )
        .hint("other account name")
        .build()
    {
        let _ = session.submit(
            OperatorCommand::Profile(ProfileCommand::Form(FormCommand::EditProfileDraft(
                frontend_core::command::ProfileDraftField::Settings,
            ))),
            Targets::Application,
        );
    }
    ui.text_wrapped(
        "run this account in Duel Arena Clue helper mode when clue 3554 needs the crossing",
    );
}

/// Random-event toggles, per-event Guardian policies and lamp rewards; saved through the shared
/// vault path.
pub(super) fn slot_random_section(ui: &Ui, session: &mut Session) {
    random_events_row(ui, session);
    ui.text_wrapped("Off: show event status only; do not handle or hold events.");
    guardian_policies(ui, session);
    lamp_auto_row(ui, session);
    ui.text_wrapped(
        "this profile; claim a lamp reward without a confirmation click (guardian rubs when lamp auto is on).",
    );
    lamp_skill_row(ui, session);
}

/// Stage the guardian edit for the draft's current values, submit it to the
/// profile target when one is set, then save the settings draft. The random,
/// policy, lamp-auto and lamp-skill edits share this exact order.
fn stage_guardian_and_save(session: &mut Session, edit: frontend_core::GuardianEdit) {
    if let Some(name) = session
        .profile_editor
        .target()
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
    {
        session.core.stage_guardian(edit);
        if let Some(submitted) = session.submit(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetGuardian)),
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

/// The random-events toggle: writing the draft also stages the guardian
/// fields and saves the settings draft.
fn random_events_row(ui: &Ui, session: &mut Session) {
    let mut events = session.profile_editor.draft().settings().random_events();
    if !ui.checkbox("random events", &mut events) {
        return;
    }
    *session
        .profile_editor
        .draft_mut()
        .settings_mut()
        .random_events_mut() = events;
    let skill = session
        .profile_editor
        .draft()
        .settings()
        .lamp_skill()
        .to_string();
    let lamp_auto = session.profile_editor.draft().settings().lamp_auto();
    stage_guardian_and_save(
        session,
        frontend_core::GuardianEdit::fields(frontend_core::GuardianRandom {
            random_events: events,
            lamp_skill: skill,
            lamp_auto,
        }),
    );
}

/// The Policies header and the per-event Guardian policy combos.
fn guardian_policies(ui: &Ui, session: &mut Session) {
    let policies_open = ui.collapsing_header("Policies", TreeNodeFlags::NONE);
    ui.set_item_tooltip(frontend_core::GUARDIAN_FIGHT_HELP);
    if !policies_open {
        return;
    }
    ui.text_wrapped(frontend_core::GUARDIAN_FIGHT_HELP);
    for (event, label) in frontend_core::GUARDIAN_EVENTS {
        ui.text_disabled(label);
        ui.same_line();
        let mut policy = session
            .profile_editor
            .draft()
            .settings()
            .random_event_policy(event);
        if random_event_policy_combo(ui, event, &mut policy) {
            session
                .profile_editor
                .draft_mut()
                .settings_mut()
                .set_random_event_policy(event, policy);
            stage_guardian_and_save(session, frontend_core::GuardianEdit::policy(event, policy));
        }
        let notice = policy == frontend_core::GuardianPolicy::Fight
            && !frontend_core::guardian_fight_applies(event);
        let _warn = notice.then(|| ui.push_style_color(StyleColor::Text, WARN));
        ui.text_wrapped(frontend_core::guardian_event_help(event));
    }
}

/// The lamp-auto toggle: writing the draft also stages the guardian fields
/// and saves the settings draft.
fn lamp_auto_row(ui: &Ui, session: &mut Session) {
    let mut auto = session.profile_editor.draft().settings().lamp_auto();
    if !ui.checkbox("lamp auto", &mut auto) {
        return;
    }
    *session
        .profile_editor
        .draft_mut()
        .settings_mut()
        .lamp_auto_mut() = auto;
    let events = session.profile_editor.draft().settings().random_events();
    let skill = session
        .profile_editor
        .draft()
        .settings()
        .lamp_skill()
        .to_string();
    stage_guardian_and_save(
        session,
        frontend_core::GuardianEdit::fields(frontend_core::GuardianRandom {
            random_events: events,
            lamp_skill: skill,
            lamp_auto: auto,
        }),
    );
}

/// The lamp-skill combo: picking a skill writes the draft, stages the
/// guardian fields and saves the settings draft.
fn lamp_skill_row(ui: &Ui, session: &mut Session) {
    let mut skill = session
        .profile_editor
        .draft()
        .settings()
        .lamp_skill()
        .to_string();
    if !lamp_skill_combo(ui, &mut skill) {
        return;
    }
    session
        .profile_editor
        .draft_mut()
        .settings_mut()
        .lamp_skill_mut()
        .clone_from(&skill);
    let events = session.profile_editor.draft().settings().random_events();
    let lamp_auto = session.profile_editor.draft().settings().lamp_auto();
    stage_guardian_and_save(
        session,
        frontend_core::GuardianEdit::fields(frontend_core::GuardianRandom {
            random_events: events,
            lamp_skill: skill,
            lamp_auto,
        }),
    );
}

/// Survival and supplies: the Cure poison row. Shares the random-event vault save path; a
/// running slot sees it within one frame.
pub(super) fn slot_survival_section(ui: &Ui, session: &mut Session) {
    ui.text_disabled("Survival and supplies");
    ui.text_disabled("Cure poison");
    ui.same_line();
    let mut policy = session
        .profile_editor
        .draft()
        .settings()
        .survival()
        .cure_poison();
    if cure_poison_combo(ui, &mut policy) {
        session
            .profile_editor
            .draft_mut()
            .settings_mut()
            .survival_mut()
            .set_cure_poison(policy);
        if let Some(name) = session
            .profile_editor
            .target()
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
        {
            session
                .core
                .stage_survival(frontend_core::SurvivalEdit::cure_poison(policy));
            if let Some(submitted) = session.submit(
                OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetSurvival)),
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
    ui.text_wrapped(policy.label());
}

fn cure_poison_combo(ui: &Ui, policy: &mut frontend_core::CurePoison) -> bool {
    use frontend_core::CurePoison::{Always, Never, WhenNeeded};

    let preview = match *policy {
        WhenNeeded => "When needed",
        Always => "Always",
        Never => "Never",
    };
    let options = ComboBoxOptions::new().preview_mode(ComboBoxPreviewMode::Preview);
    let mut changed = false;
    ui.set_next_item_width(-1.0);
    if let Some(_open) = ui.begin_combo_with_flags("##cure-poison", preview, options) {
        for (option, label) in [
            (WhenNeeded, "When needed"),
            (Always, "Always"),
            (Never, "Never"),
        ] {
            let selected = option == *policy;
            if ui.selectable_config(label).selected(selected).build() {
                *policy = option;
                changed = true;
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    changed
}

/// lamp skill combo: the client skill table (the lamp dialogue's own
/// names), previewing the current value even when it is not in the list.
/// Returns true when the pick changes `skill`.
fn lamp_skill_combo(ui: &Ui, skill: &mut String) -> bool {
    let presets = lamp_skill_presets();
    let preview = skill.clone();
    ui.set_next_item_width(-1.0);
    let opts = ComboBoxOptions::new().preview_mode(ComboBoxPreviewMode::Preview);
    let mut changed = false;
    if let Some(_open) = ui.begin_combo_with_flags("##lamp-skill", &preview, opts) {
        for preset in presets {
            let selected = preset == skill;
            let _row = ui.push_style_color(StyleColor::Text, if selected { ACCENT } else { TEXT });
            if ui.selectable_config(preset).selected(selected).build() {
                *skill = preset.to_string();
                changed = true;
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    changed
}

fn random_event_policy_combo(
    ui: &Ui,
    event: &str,
    policy: &mut frontend_core::GuardianPolicy,
) -> bool {
    let id = format!("##random-event-policy-{event}");
    let options = ComboBoxOptions::new().preview_mode(ComboBoxPreviewMode::Preview);
    let mut changed = false;
    ui.set_next_item_width(-1.0);
    if let Some(_open) = ui.begin_combo_with_flags(&id, policy.label(), options) {
        for option in frontend_core::GuardianPolicy::OPTIONS {
            let selected = option == *policy;
            if ui
                .selectable_config(option.label())
                .selected(selected)
                .build()
                && apply_random_event_policy(policy, option)
            {
                changed = true;
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    changed
}

/// Apply one picked policy choice to the draft: picking the current choice
/// changes nothing and any other choice replaces it. Returns whether the
/// draft changed.
fn apply_random_event_policy(
    policy: &mut frontend_core::GuardianPolicy,
    option: frontend_core::GuardianPolicy,
) -> bool {
    if *policy == option {
        return false;
    }
    *policy = option;
    true
}

/// The lamp dialogue's skill names from the client skill table, minus the
/// unused slots.
fn lamp_skill_presets() -> Vec<&'static str> {
    api::Skill::names
        .iter()
        .copied()
        .filter(|n| !n.starts_with('-'))
        .collect()
}
