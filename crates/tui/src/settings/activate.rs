//! The settings popup's Enter/Space handling: one row at a time, the row
//! helper reads the selected row off the pane and returns the key the
//! application acts on. Profile edits, the Guardian policy cycle, the durable
//! global walk grants, the shared pause and map-bake rows, the Quester folder
//! rows, and the optional PvP and combat engine rows live here; the dispatcher in
//! [`super`] routes a row to its helper.

use frontend_core::nav_prefs::NavWalk;
use frontend_core::{GuardianPolicy, GUARDIAN_EVENTS};

use super::{SettingsEdit, SettingsKey, SettingsPane, LAMP_SKILLS};

/// The global walk permission each of rows 5-10 toggles, in row order.
const WALK_ROW_PERMISSIONS: [frontend_core::NavPreference; 6] = [
    frontend_core::NavPreference::Walk(NavWalk::AllowTeleports),
    frontend_core::NavPreference::Walk(NavWalk::AllowWilderness),
    frontend_core::NavPreference::Walk(NavWalk::AllowBankFetch),
    frontend_core::NavPreference::Walk(NavWalk::AllowDangerZones),
    frontend_core::NavPreference::Walk(NavWalk::AllowPrereqDialogue),
    frontend_core::NavPreference::Walk(NavWalk::AllowQuestStart),
];

impl SettingsPane<'_> {
    pub(super) fn activate_profile_row(&mut self) -> SettingsKey {
        match self.state.row {
            0 => SettingsKey::Changed(SettingsEdit::RandomEvents(!self.settings.random_events())),
            1 => self.cycle_lamp_skill(),
            2 => SettingsKey::Changed(SettingsEdit::LampAuto(!self.settings.lamp_auto())),
            _ => SettingsKey::Consumed,
        }
    }

    pub(super) fn activate_event_row(&mut self) -> SettingsKey {
        if self.state.row == 3 {
            self.cycle_random_event();
            SettingsKey::Consumed
        } else {
            self.activate_event_policy()
        }
    }

    pub(super) fn activate_global_row(&mut self) -> SettingsKey {
        self.activate_value();
        SettingsKey::WalkGlobal(WALK_ROW_PERMISSIONS[self.state.row - 5])
    }

    pub(super) fn activate_shared_row(&mut self) -> SettingsKey {
        if self.state.row == 11 {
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
            13 => SettingsKey::Changed(SettingsEdit::Lowmem(!self.settings.lowmem())),
            _ => SettingsKey::Changed(SettingsEdit::CurePoison(
                self.settings.survival().cure_poison().next(),
            )),
        }
    }

    pub(super) fn activate_quester_row(&mut self) -> SettingsKey {
        match self.state.row {
            14 => {
                let Some(paths) = self.quester_paths.as_deref_mut() else {
                    return SettingsKey::Consumed;
                };
                paths.set_enabled(!paths.enabled());
                SettingsKey::QuesterPathsChanged
            }
            15 => {
                if self.quester_paths.is_none() {
                    return SettingsKey::Consumed;
                }
                self.state.folder_editing = true;
                self.state.folder_changed = false;
                SettingsKey::Consumed
            }
            16 => SettingsKey::ReloadPaths,
            _ => SettingsKey::Consumed,
        }
    }

    pub(super) fn activate_optional_row(&mut self) -> SettingsKey {
        match self.state.row {
            18 => self.activate_pvp_row(),
            19 => self.activate_combat_engine_row(),
            20 => self.activate_viewport_residency_row(),
            21 => self.activate_treat_vault_friendly_row(),
            22 => self.activate_extra_friendly_row(),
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
        let next = LAMP_SKILLS
            .iter()
            .position(|skill| *skill == self.settings.lamp_skill())
            .map(|index| (index + 1) % LAMP_SKILLS.len())
            .unwrap_or(0);
        SettingsKey::Changed(SettingsEdit::LampSkill(LAMP_SKILLS[next]))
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
            5..=7 | 9..=10 => self.flip_walk_permission(),
            8 => {
                let next = self.nav.danger_level().next();
                *self.nav = self.nav.with_danger_level(next);
            }
            11 => {
                if let Some(pause) = self.pause_script_on_manual_walk_abort.as_deref_mut() {
                    *pause = !*pause;
                }
            }
            12 => *self.map_bake = self.map_bake.toggled(),
            _ => {}
        }
    }

    fn flip_walk_permission(&mut self) {
        let nav = *self.nav;
        let mut next = [
            nav.allow_teleports(),
            nav.allow_wilderness(),
            nav.allow_bank_fetch(),
            nav.allow_danger_zones(),
            nav.allow_prereq_dialogue(),
            nav.allow_quest_start(),
        ];
        let index = match self.state.row {
            5 => 0,
            6 => 1,
            7 => 2,
            9 => 4,
            10 => 5,
            _ => return,
        };
        next[index] = !next[index];
        *self.nav = frontend_core::WalkGlobals {
            allow_teleports: next[0],
            allow_wilderness: next[1],
            allow_bank_fetch: next[2],
            allow_danger_zones: next[3],
            allow_prereq_dialogue: next[4],
            allow_quest_start: next[5],
        };
    }
}
