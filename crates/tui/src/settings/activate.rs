//! The settings popup's Enter/Space handling: one row at a time, the row
//! helper reads the selected row off the pane and returns the key the
//! application acts on. Profile edits, the Guardian policy cycle, the durable
//! global walk grants, the shared pause and map-bake rows, the Quester folder
//! rows, and the optional PvP and combat engine rows live here; the dispatcher in
//! [`super`] routes a row to its helper.

use frontend_core::nav_prefs::NavWalk;
use frontend_core::{GuardianPolicy, NavPreference, GUARDIAN_EVENTS};

use super::{SettingsEdit, SettingsKey, SettingsPane, SettingsRow};

/// The global walk permission a walk row toggles.
fn walk_permission(row: SettingsRow) -> Option<NavWalk> {
    match row {
        SettingsRow::Teleports => Some(NavWalk::AllowTeleports),
        SettingsRow::Wilderness => Some(NavWalk::AllowWilderness),
        SettingsRow::BankFetch => Some(NavWalk::AllowBankFetch),
        SettingsRow::DangerZones => Some(NavWalk::AllowDangerZones),
        SettingsRow::PrereqDialogue => Some(NavWalk::AllowPrereqDialogue),
        SettingsRow::QuestStart => Some(NavWalk::AllowQuestStart),
        _ => None,
    }
}

impl SettingsPane<'_> {
    pub(super) fn activate_profile_row(&mut self) -> SettingsKey {
        match self.state.row {
            SettingsRow::RandomEvents => {
                SettingsKey::Changed(SettingsEdit::RandomEvents(!self.settings.random_events()))
            }
            SettingsRow::LampSkill => self.cycle_lamp_skill(),
            SettingsRow::LampAuto => {
                SettingsKey::Changed(SettingsEdit::LampAuto(!self.settings.lamp_auto()))
            }
            _ => SettingsKey::Consumed,
        }
    }

    pub(super) fn activate_event_row(&mut self) -> SettingsKey {
        if self.state.row == SettingsRow::Event {
            self.cycle_random_event();
            SettingsKey::Consumed
        } else {
            self.activate_event_policy()
        }
    }

    pub(super) fn activate_global_row(&mut self) -> SettingsKey {
        let Some(walk) = walk_permission(self.state.row) else {
            return SettingsKey::Consumed;
        };
        self.activate_value();
        SettingsKey::WalkGlobal(NavPreference::Walk(walk))
    }

    pub(super) fn activate_shared_row(&mut self) -> SettingsKey {
        if self.state.row == SettingsRow::ManualWalkPause {
            if self.pause_script_on_manual_walk_abort.is_some() {
                self.activate_value();
                SettingsKey::PauseScriptOnManualWalkAbort
            } else {
                SettingsKey::Consumed
            }
        } else {
            self.activate_value();
            SettingsKey::MapBake
        }
    }

    pub(super) fn activate_survival_edit(&mut self) -> SettingsKey {
        match self.state.row {
            SettingsRow::Memory => {
                SettingsKey::Changed(SettingsEdit::Lowmem(!self.settings.lowmem()))
            }
            _ => SettingsKey::Changed(SettingsEdit::CurePoison(
                self.settings.survival().cure_poison().next(),
            )),
        }
    }

    pub(super) fn activate_quester_row(&mut self) -> SettingsKey {
        match self.state.row {
            SettingsRow::PathsEnabled => {
                let Some(paths) = self.quester_paths.as_deref_mut() else {
                    return SettingsKey::Consumed;
                };
                paths.set_enabled(!paths.enabled());
                SettingsKey::QuesterPathsChanged
            }
            SettingsRow::PathsFolder => {
                if self.quester_paths.is_none() {
                    return SettingsKey::Consumed;
                }
                self.state.folder_editing = true;
                self.state.folder_changed = false;
                SettingsKey::Consumed
            }
            SettingsRow::ReloadPaths => SettingsKey::ReloadPaths,
            _ => SettingsKey::Consumed,
        }
    }

    pub(super) fn activate_optional_row(&mut self) -> SettingsKey {
        match self.state.row {
            SettingsRow::StartFights => self.activate_pvp_row(),
            SettingsRow::CombatEngine => self.activate_combat_engine_row(),
            SettingsRow::ViewportResidency => self.activate_viewport_residency_row(),
            SettingsRow::TreatVaultFriendly => self.activate_treat_vault_friendly_row(),
            SettingsRow::ExtraFriendly => self.activate_extra_friendly_row(),
            _ => SettingsKey::Consumed,
        }
    }

    fn activate_treat_vault_friendly_row(&mut self) -> SettingsKey {
        let Some(cfg) = self.friendly_targets.as_deref_mut() else {
            return SettingsKey::Consumed;
        };
        let next = !cfg.treat_vault_profiles_as_friendly();
        cfg.set_treat_vault_profiles_as_friendly(next);
        SettingsKey::TreatVaultFriendly(next)
    }

    fn activate_extra_friendly_row(&mut self) -> SettingsKey {
        if self.friendly_edit_buf.is_none() {
            return SettingsKey::Consumed;
        }
        self.state.friendly_editing = true;
        SettingsKey::Consumed
    }

    fn activate_viewport_residency_row(&mut self) -> SettingsKey {
        let Some(residency) = self.viewport_residency.as_deref_mut() else {
            return SettingsKey::Consumed;
        };
        *residency = residency.next();
        SettingsKey::ViewportResidency
    }

    fn activate_pvp_row(&mut self) -> SettingsKey {
        match self.pvp_start_fights.as_deref_mut() {
            Some(view) => {
                let next = !view.shown();
                view.begin(next);
                SettingsKey::PvpStartFights(next)
            }
            None => SettingsKey::Consumed,
        }
    }

    fn activate_combat_engine_row(&mut self) -> SettingsKey {
        use frontend_core::CombatEngineMode::{Legacy, NeuralPolicy};

        let Some(engine) = self.combat_engine.as_deref_mut() else {
            return SettingsKey::Consumed;
        };
        engine.mode = match engine.mode {
            Legacy if frontend_core::neural_combat_available() => NeuralPolicy,
            Legacy => return SettingsKey::Consumed,
            NeuralPolicy => Legacy,
        };
        SettingsKey::CombatEngine
    }

    fn cycle_lamp_skill(&mut self) -> SettingsKey {
        let skills = frontend_core::lamp_skill_names();
        let next = skills
            .iter()
            .position(|skill| *skill == self.settings.lamp_skill())
            .map(|index| (index + 1) % skills.len())
            .unwrap_or(0);
        SettingsKey::Changed(SettingsEdit::LampSkill(skills[next]))
    }

    fn cycle_random_event(&mut self) {
        self.state.random_event_index = (self.state.random_event_index + 1) % GUARDIAN_EVENTS.len();
    }

    fn activate_event_policy(&mut self) -> SettingsKey {
        let (event, _) = GUARDIAN_EVENTS[self.state.random_event_index % GUARDIAN_EVENTS.len()];
        let policy = match self.settings.random_event_policy(event) {
            GuardianPolicy::Flee => GuardianPolicy::Fight,
            GuardianPolicy::Fight => GuardianPolicy::Flee,
        };
        let edit = SettingsEdit::RandomEventPolicy { event, policy };
        if policy == GuardianPolicy::Fight && !frontend_core::guardian_fight_applies(event) {
            return SettingsKey::ChangedWithNotice(edit, frontend_core::guardian_event_help(event));
        }
        SettingsKey::Changed(edit)
    }

    fn activate_value(&mut self) {
        match self.state.row {
            SettingsRow::DangerZones => {
                let next = self.nav.danger_level().next();
                *self.nav = self.nav.with_danger_level(next);
            }
            SettingsRow::ManualWalkPause => {
                if let Some(pause) = self.pause_script_on_manual_walk_abort.as_deref_mut() {
                    *pause = !*pause;
                }
            }
            SettingsRow::MapBake => *self.map_bake = self.map_bake.toggled(),
            row => {
                if let Some(walk) = walk_permission(row) {
                    self.flip_walk_permission(walk);
                }
            }
        }
    }

    fn flip_walk_permission(&mut self, walk: NavWalk) {
        let nav = &mut *self.nav;
        let flag = match walk {
            NavWalk::AllowTeleports => &mut nav.allow_teleports,
            NavWalk::AllowWilderness => &mut nav.allow_wilderness,
            NavWalk::AllowBankFetch => &mut nav.allow_bank_fetch,
            NavWalk::AllowPrereqDialogue => &mut nav.allow_prereq_dialogue,
            NavWalk::AllowQuestStart => &mut nav.allow_quest_start,
            NavWalk::AllowDangerZones => return,
        };
        *flag = !*flag;
    }
}
