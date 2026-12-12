//! Settings popup (spec `2026-09-01-headless-tui-design.md`): an overlay
//! (`o` on the Bot tab, or the palette) with the selected profile's
//! random-event toggle, per-event Guardian policy, and lamp reward settings,
//! plus durable global walk grants (teleports / wilderness / danger zones),
//! manual WalkTo bank fetch, and the remembered terrain-bake choice shared
//! with the panel. Profile settings return typed edits for the application
//! to stage through the command seam (`--live` stays ephemeral). Not crowding
//! the main view — a small centered box drawn after the panes.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

use frontend_core::quester_paths::QuesterPathsView;
use frontend_core::{
    CurePoison, FormNotice, GuardianPolicy, MapBakeChoice, MemoryNotice, NavPreference, Setting,
    SettingsDraft,
};

use crate::app::SettingFeedback;

mod activate;
mod render;
mod text;

pub(crate) use text::{draw_wrapped, wrapped_lines, wrapped_rows};

/// The popup's title while no profile is bound to it.
pub const TITLE: &str = "settings";

/// The last line of a selected setting taller than the viewport: which of
/// its lines are hidden and the key that shows them.
const MORE_BELOW: &str = "↓ more of this setting below (Down)";
const MORE_ABOVE: &str = "↑ more of this setting above (Up)";
const MORE_ABOVE_AND_BELOW: &str = "↕ more of this setting above (Up) and below (Down)";
/// The first line of the notice area under the rows when the notices need
/// more lines than the popup leaves them: which notices are hidden and the
/// key that shows them.
const NOTICES_ABOVE: &str = "↑ more notices above (PgUp)";
const NOTICES_BELOW: &str = "↓ more notices below (PgDn)";
const NOTICES_ABOVE_AND_BELOW: &str = "↕ more notices above (PgUp) and below (PgDn)";
/// Drawn on the popup's bottom border when the popup leaves no line for any
/// notice under the rows.
const NOTICES_CUT: &str = " not every notice fits: make the terminal taller ";
/// The lead of the refusal notice while the preferences are refused: no
/// row's value is a saved one, and no change saves.
pub const PREFERENCES_NOT_LOADED: &str = "Preferences not loaded; nothing here is saved:";

/// Lamp skills the popup cycles, in display order.
pub const LAMP_SKILLS: [&str; 7] = [
    "attack",
    "strength",
    "defence",
    "hitpoints",
    "ranged",
    "prayer",
    "magic",
];

/// Mutable settings-pane state: whether the popup is open and which row
/// the operator is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SettingsState {
    pub open: bool,
    /// 0=random events, 1=lamp skill, 2=lamp auto, 3=event, 4=event policy,
    /// 5=teleports, 6=wilderness, 7=bank fetch, 8=danger zones,
    /// 9=prerequisite dialogue, 10=quest start, 11=manual-walk pause,
    /// 12=map bake, 13=memory, 14=folder gate, 15=paths folder, 16=reload
    /// paths, 17=cure poison, 18=start fights with players, 19=combat engine,
    /// 20=viewport residency, 21=treat vault profiles as friendly,
    /// 22=extra friendly players.
    pub row: usize,
    /// Selected per-event policy row.
    pub random_event_index: usize,
    /// Path folder text input is active.
    pub folder_editing: bool,
    /// Text changed during this folder edit and needs persistence when closed.
    pub folder_changed: bool,
    /// Extra friendly player text input is active on row 22.
    pub friendly_editing: bool,
    /// The neural policy path text input is active on row 19.
    pub combat_path_editing: bool,
    /// Text changed during this policy path edit and needs persistence when closed.
    pub combat_path_changed: bool,
    /// A process-owned shared-preferences save has not settled yet.
    pub preferences_pending: bool,
    /// Hit targets from the last drawn viewport, including wrapped rows.
    pub row_areas: [Rect; 23],
    /// The row whose own lines [`Self::detail_scroll`] scrolls.
    pub detail_row: usize,
    /// Lines of the selected setting scrolled out above the viewport when
    /// the setting (with its saved state or failure) is taller than the
    /// viewport. Up and Down scroll these lines before they move the row.
    pub detail_scroll: u16,
    /// The largest [`Self::detail_scroll`] the last drawn viewport allowed
    /// (0 when the selected setting fits).
    pub detail_max: u16,
    /// Notice lines hidden below the notice area under the rows, when the
    /// notices need more lines than the popup leaves them. PageUp and
    /// PageDown scroll them. The area first shows the last notices.
    pub notice_scroll: u16,
    /// The largest [`Self::notice_scroll`] the last drawn popup allowed (0
    /// when every notice fits).
    pub notice_max: u16,
    /// Lines one PageUp or PageDown scrolls: the height of the last drawn
    /// notice window.
    pub notice_page: u16,
}

impl SettingsState {
    pub(crate) fn row_at(&self, col: u16, row: u16) -> Option<usize> {
        self.row_areas.iter().position(|area| {
            col >= area.x && col < area.right() && row >= area.y && row < area.bottom()
        })
    }
}

/// One profile-setting value selected by the popup. The app stages it and
/// submits `EditProfileDraft(Settings)` in the same dispatch handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEdit {
    RandomEvents(bool),
    LampSkill(&'static str),
    LampAuto(bool),
    RandomEventPolicy {
        event: &'static str,
        policy: GuardianPolicy,
    },
    Lowmem(bool),
    CurePoison(CurePoison),
}

/// The outcome of one settings key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsKey {
    /// A profile setting edit for the app to stage and submit.
    Changed(SettingsEdit),
    /// A Fight saved for an event it does not apply to, with the event's
    /// own explanation to show.
    ChangedWithNotice(SettingsEdit, &'static str),
    /// The remembered map-bake choice changed; persist it to the shared
    /// prefs (`panel-ui.json`).
    MapBake,
    /// The shared viewport residency policy changed; persist it to shared prefs.
    ViewportResidency,
    /// A durable global walk permission changed.
    WalkGlobal(NavPreference),
    /// The global manual-walk pause preference changed and needs persistence.
    PauseScriptOnManualWalkAbort,
    /// The global PvP setting changed; the value is what the row now shows.
    PvpStartFights(bool),
    /// The vault-profile friendly lockout toggled.
    TreatVaultFriendly(bool),
    /// Commit the typed extra friendly player name.
    AddExtraFriendly,
    /// Remove the last extra friendly player name.
    RemoveLastExtraFriendly,
    /// The combat engine choice changed and needs shared persistence.
    CombatEngine,
    /// The Quester folder settings changed and need shared persistence.
    QuesterPathsChanged,
    /// Reload the shared Path registry without starting a Path.
    ReloadPaths,
    /// Relog the bound member now to apply the entire queued memory mode.
    MemoryRelog,
    /// The key was consumed but nothing changed (navigation, Esc).
    Consumed,
    /// Not a settings key.
    Ignored,
}

/// The settings popup widget over a [`SettingsDraft`]. `title` names the
/// bound profile (for example `settings — alice`). `notice` is the bound
/// profile's save feedback, drawn under the rows: a refusal or a failed
/// write in red with [`NOTHING_SAVED`], or `Saved <name>.` in green once the
/// write is durable. `memory` is the bound slot's applied vs queued mode;
/// changes take effect only at the next login, with an explicit `r` offer.
/// The notices are drawn into the same buffer as the settings rows.
pub struct SettingsPane<'a> {
    pub settings: &'a SettingsDraft,
    pub nav: &'a mut frontend_core::WalkGlobals,
    pub map_bake: &'a mut MapBakeChoice,
    pub state: &'a mut SettingsState,
    pub pause_script_on_manual_walk_abort: Option<&'a mut bool>,
    pub pvp_start_fights: Option<&'a mut frontend_core::PvpSettingView>,
    pub friendly_targets: Option<&'a mut frontend_core::FriendlyTargetConfig>,
    pub friendly_edit_buf: Option<&'a mut String>,
    pub viewport_residency: Option<&'a mut frontend_core::ViewportResidency>,
    pub combat_engine: Option<&'a mut frontend_core::CombatEnginePreference>,
    pub quester_paths: Option<&'a mut QuesterPathsView>,
    pub quester_paths_notice: Option<&'a str>,
    pub quester_paths_notice_error: bool,
    pub quester_paths_reloading: bool,
    pub title: &'a str,
    pub notice: Option<&'a FormNotice>,
    pub memory: Option<MemoryNotice>,
    /// What the core shows beside each saved setting: pending, or the
    /// retained failure (copied from the core each pump).
    pub feedback: &'a [(Setting, SettingFeedback)],
    /// Why the preferences did not load (path, cause, remedy) while they
    /// are refused: drawn in red as the last notice, so the rows' values
    /// are not mistaken for saved ones.
    pub preferences_refused: Option<&'a str>,
}

impl<'a> SettingsPane<'a> {
    pub fn new(
        settings: &'a SettingsDraft,
        nav: &'a mut frontend_core::WalkGlobals,
        map_bake: &'a mut MapBakeChoice,
        state: &'a mut SettingsState,
    ) -> Self {
        Self {
            settings,
            nav,
            map_bake,
            state,
            title: TITLE,
            notice: None,
            memory: None,
            feedback: &[],
            preferences_refused: None,
            pause_script_on_manual_walk_abort: None,
            pvp_start_fights: None,
            friendly_targets: None,
            friendly_edit_buf: None,
            viewport_residency: None,
            combat_engine: None,
            quester_paths: None,
            quester_paths_notice: None,
            quester_paths_notice_error: false,
            quester_paths_reloading: false,
        }
    }

    /// Bind the shared global pause preference to the settings row.
    pub fn pause_script_on_manual_walk_abort(mut self, value: &'a mut bool) -> Self {
        self.pause_script_on_manual_walk_abort = Some(value);
        self
    }

    /// Bind the global "Start fights with players" setting to its row.
    pub fn pvp_start_fights(mut self, value: &'a mut frontend_core::PvpSettingView) -> Self {
        self.pvp_start_fights = Some(value);
        self
    }

    /// Bind the shared friend-or-foe combat target lockout config and edit buffer.
    pub fn friendly_targets(
        mut self,
        config: &'a mut frontend_core::FriendlyTargetConfig,
        edit_buf: &'a mut String,
    ) -> Self {
        self.friendly_targets = Some(config);
        self.friendly_edit_buf = Some(edit_buf);
        self
    }

    /// Bind the shared combat engine preference.
    pub fn combat_engine(mut self, value: &'a mut frontend_core::CombatEnginePreference) -> Self {
        self.combat_engine = Some(value);
        self
    }

    /// Bind the shared 3D viewport residency setting.
    pub fn viewport_residency(mut self, value: &'a mut frontend_core::ViewportResidency) -> Self {
        self.viewport_residency = Some(value);
        self
    }

    /// Bind shared Quester Path settings.
    pub fn quester_paths(mut self, value: &'a mut QuesterPathsView) -> Self {
        self.quester_paths = Some(value);
        self
    }

    /// One key while the popup is open. Up/Down move the row; when the
    /// selected setting (with its saved state or failure) is taller than the
    /// viewport they scroll its own lines first. PageUp/PageDown scroll the
    /// notices under the rows when they do not all fit. Enter/Space toggles
    /// settings, and `e` edits the neural policy path on the combat engine row; `r` relogs the bound member
    /// only while its login mode differs and no relog is queued. Esc closes.
    pub fn on_key(&mut self, key: KeyEvent) -> SettingsKey {
        if self.state.folder_editing {
            return self.folder_key(key);
        }
        if self.state.friendly_editing {
            return self.friendly_key(key);
        }
        if self.state.combat_path_editing {
            return self.combat_path_key(key);
        }
        if let Some(result) = self.notice_key(key.code) {
            return result;
        }
        self.nav_key(key).unwrap_or(SettingsKey::Ignored)
    }

    fn notice_key(&mut self, code: KeyCode) -> Option<SettingsKey> {
        match code {
            KeyCode::Char('r') if self.memory.is_some_and(MemoryNotice::can_relog) => {
                Some(SettingsKey::MemoryRelog)
            }
            KeyCode::Char('r') => Some(SettingsKey::Consumed),
            KeyCode::Char('e') if self.state.row == 19 => Some(self.begin_combat_path_edit()),
            _ => None,
        }
    }

    /// Start typing the neural policy path, when the neural engine is selected.
    fn begin_combat_path_edit(&mut self) -> SettingsKey {
        let neural = self
            .combat_engine
            .as_deref()
            .is_some_and(|engine| engine.mode == frontend_core::CombatEngineMode::NeuralPolicy);
        if neural {
            self.state.combat_path_editing = true;
            self.state.combat_path_changed = false;
        }
        SettingsKey::Consumed
    }

    fn combat_path_key(&mut self, key: KeyEvent) -> SettingsKey {
        match key.code {
            KeyCode::Enter | KeyCode::Esc => {
                self.state.combat_path_editing = false;
                if let Some(engine) = self.combat_engine.as_deref_mut() {
                    let trimmed = engine.neural_policy_path.trim();
                    if trimmed.len() != engine.neural_policy_path.len() {
                        engine.neural_policy_path = trimmed.to_string();
                        self.state.combat_path_changed = true;
                    }
                }
                if std::mem::take(&mut self.state.combat_path_changed) {
                    SettingsKey::CombatEngine
                } else {
                    SettingsKey::Consumed
                }
            }
            KeyCode::Backspace => {
                if let Some(engine) = self.combat_engine.as_deref_mut() {
                    if engine.neural_policy_path.pop().is_some() {
                        self.state.combat_path_changed = true;
                    }
                }
                SettingsKey::Consumed
            }
            KeyCode::Char(character)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                if let Some(engine) = self.combat_engine.as_deref_mut() {
                    engine.neural_policy_path.push(character);
                    self.state.combat_path_changed = true;
                }
                SettingsKey::Consumed
            }
            _ => SettingsKey::Consumed,
        }
    }

    fn nav_key(&mut self, key: KeyEvent) -> Option<SettingsKey> {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => Some(self.step_row(true)),
            KeyCode::Down | KeyCode::Char('j') => Some(self.step_row(false)),
            KeyCode::PageUp | KeyCode::PageDown => {
                Some(self.scroll_notices(key.code == KeyCode::PageUp))
            }
            KeyCode::Enter => Some(self.activate()),
            KeyCode::Backspace | KeyCode::Delete if self.state.row == 22 => {
                Some(self.remove_last_friendly())
            }
            KeyCode::Char(' ') if self.state.row == 16 || self.state.row == 22 => {
                Some(SettingsKey::Consumed)
            }
            KeyCode::Char(' ') => Some(self.activate()),
            KeyCode::Esc => {
                self.state.open = false;
                Some(SettingsKey::Consumed)
            }
            _ => None,
        }
    }

    fn step_row(&mut self, up: bool) -> SettingsKey {
        if up {
            if self.state.detail_row == self.state.row && self.state.detail_scroll > 0 {
                self.state.detail_scroll -= 1;
            } else {
                self.state.row = self.state.row.saturating_sub(1);
                self.reset_detail();
            }
        } else if self.state.detail_row == self.state.row
            && self.state.detail_scroll < self.state.detail_max
        {
            self.state.detail_scroll += 1;
        } else {
            self.state.row = (self.state.row + 1).min(22);
            self.reset_detail();
        }
        SettingsKey::Consumed
    }

    fn scroll_notices(&mut self, up: bool) -> SettingsKey {
        if up {
            self.state.notice_scroll = self
                .state
                .notice_scroll
                .saturating_add(self.state.notice_page.max(1))
                .min(self.state.notice_max);
        } else {
            self.state.notice_scroll = self
                .state
                .notice_scroll
                .saturating_sub(self.state.notice_page.max(1));
        }
        SettingsKey::Consumed
    }

    /// The selected row changed: its own lines start at its top.
    fn reset_detail(&mut self) {
        self.state.detail_row = self.state.row;
        self.state.detail_scroll = 0;
        self.state.detail_max = 0;
    }

    fn folder_key(&mut self, key: KeyEvent) -> SettingsKey {
        match key.code {
            KeyCode::Enter | KeyCode::Esc => {
                self.state.folder_editing = false;
                if std::mem::take(&mut self.state.folder_changed) {
                    SettingsKey::QuesterPathsChanged
                } else {
                    SettingsKey::Consumed
                }
            }
            KeyCode::Backspace => {
                let Some(paths) = self.quester_paths.as_deref_mut() else {
                    return SettingsKey::Consumed;
                };
                let mut folder = paths.folder().to_string_lossy().into_owned();
                if folder.pop().is_some() {
                    paths.set_folder(folder.into());
                    self.state.folder_changed = true;
                }
                SettingsKey::Consumed
            }
            KeyCode::Char(character)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                if let Some(paths) = self.quester_paths.as_deref_mut() {
                    let mut folder = paths.folder().to_string_lossy().into_owned();
                    folder.push(character);
                    paths.set_folder(folder.into());
                    self.state.folder_changed = true;
                }
                SettingsKey::Consumed
            }
            _ => SettingsKey::Consumed,
        }
    }

    fn activate(&mut self) -> SettingsKey {
        match self.state.row {
            0..=2 => self.activate_profile_row(),
            3..=4 => self.activate_event_row(),
            5..=10 => self.activate_global_row(),
            11..=12 => self.activate_shared_row(),
            13 | 17 => self.activate_survival_edit(),
            14..=16 => self.activate_quester_row(),
            18..=22 => self.activate_optional_row(),
            _ => SettingsKey::Consumed,
        }
    }

    fn friendly_key(&mut self, key: KeyEvent) -> SettingsKey {
        match key.code {
            KeyCode::Enter => {
                self.state.friendly_editing = false;
                let has_text = self
                    .friendly_edit_buf
                    .as_deref()
                    .is_some_and(|buf| !buf.trim().is_empty());
                if has_text {
                    SettingsKey::AddExtraFriendly
                } else {
                    SettingsKey::Consumed
                }
            }
            KeyCode::Esc => {
                self.state.friendly_editing = false;
                if let Some(buf) = self.friendly_edit_buf.as_deref_mut() {
                    buf.clear();
                }
                SettingsKey::Consumed
            }
            KeyCode::Backspace => {
                if let Some(buf) = self.friendly_edit_buf.as_deref_mut() {
                    let _ = buf.pop();
                }
                SettingsKey::Consumed
            }
            KeyCode::Char(ch)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                if let Some(buf) = self.friendly_edit_buf.as_deref_mut() {
                    buf.push(ch);
                }
                SettingsKey::Consumed
            }
            _ => SettingsKey::Consumed,
        }
    }

    fn remove_last_friendly(&mut self) -> SettingsKey {
        let has_any = self
            .friendly_targets
            .as_deref()
            .is_some_and(|cfg| !cfg.extra_friendly_names().is_empty());
        if has_any {
            SettingsKey::RemoveLastExtraFriendly
        } else {
            SettingsKey::Consumed
        }
    }
}

impl Widget for SettingsPane<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        render::render(self, area, buf);
    }
}
