//! App-owned overlays: help, the command palette, confirmations, context
//! menus, the full-message viewer and the armed manual-walk box. An open
//! overlay takes every key and every click (a click outside a menu only
//! closes it), so nothing leaks to the panes or to the bots behind it.

use crossterm::event::{KeyEvent, KeyModifiers};
use ratatui::text::Line;

use crate::app::TuiApp;
use crate::commands::Command;
use crate::fleet_card::CardPicker;
use crate::help::HelpState;
use crate::layout::Screen;
use crate::new_profile::NewProfileView;
use crate::palette::PaletteState;
#[cfg(feature = "js")]
use crate::profile_import::ImportView;
use crate::world_picker::WorldPicker;

mod click;
mod draw;
mod keys;

#[derive(Debug, PartialEq, Eq)]
pub enum Modal {
    Help(HelpState),
    Palette(PaletteState),
    Confirm(Confirm),
    Context(ContextMenu),
    /// A full text the one-line views cut: the message line's, or a script's
    /// park reason. It holds the text it was opened with, so the text is
    /// still there after the message line's 15 s are up.
    Message {
        scroll: u16,
        title: String,
        text: String,
    },
    /// WASD walking is armed for the selected bot until Esc.
    Manual,
    /// Import rs2b0t's profile export: path, preview, report.
    #[cfg(feature = "js")]
    ProfileImport(ImportView),
    /// Add a profile to the vault: username and its own password, over
    /// the shared profile form the binary owns.
    NewProfile(NewProfileView),
    /// Pick the card the fleet actions use (Enter picks, Esc keeps).
    FleetCard(CardPicker),
    /// Pick the world a bot (or the marked bots) moves to (Enter picks, Esc
    /// cancels). Picking asks core for a plan; it moves nothing itself.
    WorldPicker(WorldPicker),
}

impl Modal {
    /// The keyboard scope the footer names while this overlay is open.
    pub fn scope(&self) -> &'static str {
        match self {
            Modal::Help(_) => "Help",
            Modal::Palette(_) => "Command palette",
            Modal::Confirm(_) => "Confirm",
            Modal::Context(_) => "Menu",
            Modal::Message { .. } => "Message",
            Modal::Manual => "Manual walk",
            other => other.scope_secondary(),
        }
    }

    fn scope_secondary(&self) -> &'static str {
        match self {
            #[cfg(feature = "js")]
            Modal::ProfileImport(_) => "rs2b0t import",
            Modal::NewProfile(_) => "New profile",
            Modal::FleetCard(_) => "Fleet card",
            Modal::WorldPicker(_) => "World picker",
            _ => "",
        }
    }

    pub fn hints(&self) -> &'static str {
        match self {
            Modal::Help(_) => "type to search · Up/Down scroll · Esc close",
            Modal::Palette(_) => "type to filter · Up/Down · Enter run · Esc close",
            Modal::Confirm(_) => {
                "Up/Down or j/k scroll · PgUp/PgDn faster · Enter/y confirm · Esc/n cancel"
            }
            Modal::Context(_) => "Up/Down · Enter run · Esc close",
            Modal::Message { .. } => "Up/Down scroll · Esc close",
            Modal::Manual => "W A S D / arrows step one tile · Esc disarm",
            other => other.hints_secondary(),
        }
    }

    fn hints_secondary(&self) -> &'static str {
        match self {
            #[cfg(feature = "js")]
            Modal::ProfileImport(view) => view.hints(),
            Modal::NewProfile(view) => view.hints(),
            Modal::FleetCard(_) => "Up/Down · Enter pick · Esc keep the card",
            Modal::WorldPicker(_) => "Up/Down · Enter pick · Esc cancel",
            _ => "",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Confirm {
    pub kind: ConfirmKind,
    /// Shown above the buttons (for example after the scope changed).
    pub note: Option<&'static str>,
    /// First wrapped body row shown in the confirmation.
    pub scroll: u16,
    /// The first experimental Luau enable was submitted and awaits its
    /// durable enabled value before the warning can close.
    pub(crate) luau_enable_submitted: bool,
    /// A Luau setting save awaits its durable value before the prompt can close.
    pub(crate) luau_setting_waiting: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    /// Remove this member from the fleet (the target is frozen here).
    Remove(String),
    Quit,
    /// Relog this member now so a memory-mode switch reaches the server.
    /// Offered when running script work would be interrupted or a queued
    /// Start would be cancelled.
    MemoryRelog(String),
    /// A fleet action core froze (`PlanFleetAction`) that asks first:
    /// `prompt` is core's own text, shown as it is. Confirm runs the plan,
    /// Cancel drops it.
    FleetPlan {
        action: frontend_core::FleetAction,
        prompt: String,
    },
    /// Enable the experimental Luau runtime or disable it.
    Luau(frontend_core::luau_prefs::LuauPrompt),
    /// A game action asked for in WATCH, or the first one while a script
    /// runs. Confirm takes control and runs it.
    TakeControl {
        act: crate::app::GameAct,
        /// The bot was only watched.
        watch: bool,
        /// What acting interrupts, when a script runs.
        script: Option<String>,
    },
    /// A settings write saved successfully but its running script needs a restart.
    RestartSettings {
        op: frontend_core::OperationId,
        /// Live prompt length when this summary was built. Compared on poll
        /// so an in-place target removal redraws without allocating.
        target_count: usize,
        summary: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenu {
    pub title: String,
    pub items: Vec<ContextItem>,
    pub cursor: usize,
    /// Screen cell the menu opened at.
    pub at: (u16, u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextItem {
    Select(String),
    Mark(String),
    /// Select the bot and show one of its tabs.
    Open(String, Screen),
    Run(Command),
    /// A minimenu row of the 3D viewport.
    Scene(crate::app::SceneRow),
}

impl ContextItem {
    pub(crate) fn label(&self, app: &TuiApp) -> String {
        match self {
            ContextItem::Select(name) => format!("Select {name}"),
            ContextItem::Mark(name) if app.is_marked_name(name) => {
                format!("Unselect row {name}")
            }
            ContextItem::Mark(name) => format!("Select row {name} (group)"),
            ContextItem::Open(name, screen) => format!("{} of {name}", screen.label()),
            ContextItem::Scene(row) => row.label.clone(),
            ContextItem::Run(command) => {
                let mut label = command.label(app).to_string();
                if let Err(reason) = command.availability(app) {
                    label.push_str(" - ");
                    label.push_str(reason.text());
                }
                label
            }
        }
    }
}

/// Rows `line` occupies when word-wrapped at `width` cells, mirroring
/// the confirmation paragraph's `Wrap { trim: false }`: words move
/// whole to the next row, a word longer than a row starts on a fresh
/// row and is then split across rows, and the separating space stays
/// on the row it ends. Used to size the confirm popup so wrapped
/// text is never clipped; the popup keeps one further row of slack
/// below the text.
fn wrapped_rows(line: &str, width: usize) -> usize {
    let mut rows = 1;
    let mut col = 0;
    for (index, word) in line.split(' ').enumerate() {
        if index > 0 {
            if col >= width {
                rows += 1;
                col = 0;
            } else {
                col += 1;
            }
        }
        let mut rest = Line::from(word).width();
        if col > 0 && col + rest > width {
            rows += 1;
            col = 0;
        }
        while rest > 0 {
            if col >= width {
                rows += 1;
                col = 0;
            }
            let take = rest.min(width - col);
            col += take;
            rest -= take;
        }
    }
    rows
}

impl Confirm {
    pub(crate) fn title(&self) -> &'static str {
        match &self.kind {
            ConfirmKind::Remove(_) => "Remove from fleet",
            ConfirmKind::Quit => "Quit tui-play",
            ConfirmKind::MemoryRelog(_) => "Relog now",
            ConfirmKind::FleetPlan { action, .. } => action.verb(),
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::FirstEnable)
            | ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::Disable) => {
                frontend_core::luau_prefs::WARNING_TITLE
            }
            ConfirmKind::RestartSettings { .. } => "Restart script settings",
            ConfirmKind::TakeControl { watch: true, .. } => "Take control",
            ConfirmKind::TakeControl { .. } => "Interrupt the script",
        }
    }

    pub(crate) fn lines(&self, app: &TuiApp) -> Vec<String> {
        let mut lines = self.body_lines(app);
        if let Some(note) = self.note {
            lines.push(note.into());
        }
        lines
    }

    fn body_lines(&self, app: &TuiApp) -> Vec<String> {
        match &self.kind {
            ConfirmKind::Remove(name) => vec![
                format!("Remove BOT {name} from the fleet?"),
                "It logs out cleanly, then its slot stops.".into(),
                "The vault profile is kept: this is not Delete profile.".into(),
            ],
            ConfirmKind::MemoryRelog(name) => vec![
                format!("Relog BOT {name} now?"),
                "It logs out and back in through the login queue, so the".into(),
                "memory switch reaches the server tabs and sound.".into(),
                "Running script work is interrupted; a queued Start is cancelled.".into(),
            ],
            ConfirmKind::Quit => {
                let counts = app.counts;
                vec![
                    "Quit tui-play?".into(),
                    format!(
                        "Loaded bots: {} ({} in game). They log out and stop.",
                        counts.loaded, counts.ready
                    ),
                ]
            }
            ConfirmKind::TakeControl { act, watch, script } => {
                let mut lines = vec![if *watch {
                    format!("Take control and {}?", act.label)
                } else {
                    format!("{}?", act.label)
                }];
                lines.extend(script.clone());
                lines
            }
            ConfirmKind::RestartSettings { summary, .. } => vec![
                summary.clone(),
                "The current script keeps running if you choose Later.".into(),
            ],
            ConfirmKind::FleetPlan { prompt, .. } => {
                prompt.split('\n').map(str::to_owned).collect()
            }
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::FirstEnable) => {
                self.luau_first_enable_lines(app)
            }
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::Disable) => {
                self.luau_disable_lines()
            }
        }
    }

    fn luau_first_enable_lines(&self, app: &TuiApp) -> Vec<String> {
        let mut lines = Vec::new();
        for (index, paragraph) in frontend_core::luau_prefs::WARNING_BODY
            .split("\n\n")
            .enumerate()
        {
            if index > 0 {
                lines.push(String::new());
            }
            lines.push(paragraph.to_owned());
        }
        if self.luau_setting_waiting {
            lines.push("Saving preferences…".into());
        } else if self.luau_enable_submitted {
            self.push_luau_feedback(app, &mut lines);
        }
        lines
    }

    fn push_luau_feedback(&self, app: &TuiApp, lines: &mut Vec<String>) {
        for setting in [
            frontend_core::Setting::LuauRuntime,
            frontend_core::Setting::Notice(frontend_core::OperatorNotice::ExperimentalLuau),
        ] {
            if let Some(crate::app::SettingFeedback::Failed(reason)) = app.setting_feedback(setting)
            {
                lines.push(reason.clone());
                break;
            }
        }
    }

    fn luau_disable_lines(&self) -> Vec<String> {
        let mut lines = vec![frontend_core::luau_prefs::DISABLE_BODY.into()];
        if self.luau_setting_waiting {
            lines.push("Saving preferences…".into());
        }
        lines
    }

    pub(crate) fn yes(&self) -> &'static str {
        match &self.kind {
            ConfirmKind::Remove(_) => "[Remove y]",
            ConfirmKind::Quit => "[Quit y]",
            ConfirmKind::MemoryRelog(_) => "[Relog y]",
            ConfirmKind::FleetPlan { .. } => "[Run y]",
            ConfirmKind::Luau(_) if self.luau_setting_waiting => "[Saving…]",
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::FirstEnable) => "[Enable y]",
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::Disable) => "[Continue y]",
            ConfirmKind::RestartSettings { .. } => "[Restart y]",
            ConfirmKind::TakeControl { watch: true, .. } => "[Take control y]",
            ConfirmKind::TakeControl { .. } => "[Continue y]",
        }
    }

    pub(crate) fn no(&self) -> &'static str {
        match &self.kind {
            ConfirmKind::RestartSettings { .. } => "[Later n]",
            ConfirmKind::Luau(_) if self.luau_setting_waiting => "[Wait]",
            _ => "[Cancel n]",
        }
    }
}

fn is_text(key: &KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
}

impl TuiApp {
    /// Open an app overlay, closing any other overlay or popup first: only
    /// one overlay ever owns the keyboard.
    pub fn open_modal(&mut self, modal: Modal) {
        self.settings_state.open = false;
        self.loadouts_state.open = false;
        self.params_state.open = false;
        self.modal = Some(modal);
    }

    /// Ask to confirm `kind`; nothing runs until the operator confirms.
    pub fn confirm(&mut self, kind: ConfirmKind) {
        self.open_modal(Modal::Confirm(Confirm {
            kind,
            note: None,
            scroll: 0,
            luau_enable_submitted: false,
            luau_setting_waiting: false,
        }));
    }
}
