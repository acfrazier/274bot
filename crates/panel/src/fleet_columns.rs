//! The Fleet window's toggleable status columns and how their choice is
//! stored in the panel preferences.
//!
//! Only the toggles the operator changed are written, so an unknown key from
//! a newer build survives a save by an older one, and a corrupt file is never
//! rewritten by merely opening the window.

use std::collections::HashMap;

/// Width weight of the Profile column (see [`FleetColumn::weight`]).
pub const PROFILE_WEIGHT: f32 = 120.0;
/// Width weight of the Last log column.
const LAST_LOG_WEIGHT: f32 = 240.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FleetColumn {
    /// World and login state.
    State,
    /// The profile's assigned card.
    Card,
    /// Script run state (running / paused / error).
    Run,
    /// Time since the run's Start.
    Runtime,
    /// The bot's newest log line.
    LastLog,
    /// Time since gameplay last progressed (the watchdog's clock).
    Idle,
    /// Levels gained since Start.
    Levels,
}

impl FleetColumn {
    pub const ALL: [FleetColumn; 7] = [
        Self::State,
        Self::Card,
        Self::Run,
        Self::Runtime,
        Self::LastLog,
        Self::Idle,
        Self::Levels,
    ];

    /// The key in the panel preferences.
    pub fn id(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Card => "card",
            Self::Run => "run",
            Self::Runtime => "runtime",
            Self::LastLog => "last_log",
            Self::Idle => "idle",
            Self::Levels => "levels",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::State => "World / login",
            Self::Card => "Card",
            Self::Run => "Run state",
            Self::Runtime => "Runtime",
            Self::LastLog => "Last log line",
            Self::Idle => "Since progress",
            Self::Levels => "Levels gained",
        }
    }

    /// The columns the window always had are on until turned off.
    pub fn default_on(self) -> bool {
        matches!(self, Self::State | Self::Card | Self::Run)
    }

    /// Whether the cell reads the run's progress from the host.
    pub fn needs_progress(self) -> bool {
        matches!(self, Self::Runtime | Self::Idle | Self::Levels)
    }

    /// Initial logical width. `None` stretches (Last log). Card is wide
    /// enough for `Thiever`; World / login for `ready` / `logging in`.
    pub fn init_width(self) -> Option<f32> {
        match self {
            Self::State => Some(112.0),
            Self::Card => Some(96.0),
            Self::Run => Some(80.0),
            Self::Runtime => Some(64.0),
            Self::LastLog => None,
            Self::Idle => Some(96.0),
            Self::Levels => Some(88.0),
        }
    }

    /// This column's share of the table's width. The table stretches every
    /// column with the window, so a weight is the width the column wants
    /// relative to the others; Last log takes the most.
    pub fn weight(self) -> f32 {
        self.init_width().unwrap_or(LAST_LOG_WEIGHT)
    }
}

pub fn visible(prefs: &HashMap<String, bool>, column: FleetColumn) -> bool {
    prefs
        .get(column.id())
        .copied()
        .unwrap_or_else(|| column.default_on())
}

/// Record the operator's choice. Returning to the default removes the key.
pub fn set_visible(prefs: &mut HashMap<String, bool>, column: FleetColumn, on: bool) {
    if on == column.default_on() {
        prefs.remove(column.id());
    } else {
        prefs.insert(column.id().to_string(), on);
    }
}
