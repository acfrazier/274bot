//! Panel session: the native adapter over the shared operator core
//! ([`frontend_core::OperatorSession`]). The panel keeps the render `Focus`
//! mirror, per-slot frame/input channels ([`SlotIo`] via [`PanelSurface`]),
//! audio, nav paint, WalkTo and proof-harness state.
//!
//! Every wall member is its own `Client` on its own slot thread; clicking one
//! is [`Session::select`]. Unlock spawns one Client (the focused profile);
//! MultiBox spawns the rest.

use frontend_core::command::SessionCommand;
pub use std::collections::{HashMap, HashSet};
pub use std::env;
pub use std::path::{Path, PathBuf};
pub use std::sync::atomic::{AtomicBool, Ordering};
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, Instant};

pub use api::hostlog::{Level, Source};
pub use api::snapshot::WorldTile;
pub use client_adapter::render::budget::{BudgetCharge, RenderLimit};
pub use client_adapter::render::nav_debug::{
    NavDebugCell, NavDebugColors, NavDebugHull, NavDebugPaint, NavDebugPaintBuilder, CORNER_NE,
    CORNER_NW, CORNER_SE, CORNER_SW, FACE_E, FACE_N, FACE_S, FACE_W,
};
pub use client_adapter::sound::output::AudioOut;
pub use client_adapter::Client;
pub use frontend_core::command::{DrawSwitch, RasterMode};
pub use frontend_core::frames::{AudioChange, AudioGate};
pub use frontend_core::launch::{
    BoundProfile, Passphrase, PlayConfig, PreparationCompletion, ProfileArgs, ProfileClass,
    ProfileEnv, ProfileError, ProfileLauncher, ProfilePreparation, ProfileTemplate, UnlockStage,
    ValidatedProfile,
};
pub use frontend_core::prefs::{PreferenceError, PreferencePatch, UiPreferences, Update};
#[cfg(feature = "js")]
pub use frontend_core::scripts::{CardSource, SchemaRef};
pub use frontend_core::scripts::{LoadoutForm, PaintFrame, ScriptChoice, ScriptRunState};
pub use frontend_core::surface::{FrameBuf, InputSender, SlotInput};
pub use frontend_core::walk_map::{
    select_walk_route_source, RouteProjectionView, WalkMapDemand, WalkMapJobState, WalkMapStage,
    WalkRoutePath, WalkRouteSource, WalkSlotStatus, WalkSourceStatus,
};
pub use frontend_core::{CurePoison, SurvivalEdit};
pub use frontend_core::{MapBakeChoice, ViewportResidency};
#[cfg(test)]
pub use host::SlotStatus;
pub use nav_planner::contract::{LegView, RouteView};
pub use nav_planner::paint::{
    collision_at_with, first_remaining_leg, reached, MAX_DRAW_TILES, NEAR_FULL_DENSITY,
};
pub use nav_planner::router::{FindOptions, Route};
pub use nav_planner::tile::Tile;
pub use nav_planner::transport::TransportKind;
pub use nav_planner::world::NavWorld;

pub use crate::focus::{draw_for_slot, full_rate_for, render_focused_for, world_wanted_for_slot};
#[cfg(feature = "live-harness")]
pub use crate::nav_settings::from_scenario;
pub use crate::nav_settings::{parse_html_color, NavSettings};
pub use crate::wall::Wall;
pub use frontend_core::{
    GuardianEdit, GuardianPolicy, OperatorCommand, OperatorSession, SlotAttach, SlotSurface,
    Targets,
};

/// Maximum panel-owned setting events retained between drains.
const PANEL_SETTING_EVENTS_CAP: usize = 256;

/// Refusal for a card only the JS runtime can run: the core's own text
/// (`SurfaceError::NoFactory(SurfaceKind::Js)`), so both refuse identically.
#[cfg(all(feature = "live-harness", not(feature = "js")))]
const JS_SURFACE_REFUSAL: &str = "no surface factory for Js";

/// Scatter / mainland hop only on a cold world, not after a `lostCon`
/// reconnect (that would tele the re-handshaked slot on every DC).
fn seed_on_first_world(last_login_reconnect: Option<bool>) -> bool {
    last_login_reconnect != Some(true)
}

/// Cooldown between cpal open retries after a device failure: a machine
/// without an audio device must not re-open (and re-log) every 20 ms frame.
const AUDIO_OPEN_RETRY: Duration = Duration::from_secs(5);
/// Cadence for published-catalogue probes and failed-bind retries.
const MAP_CATALOGUE_PROBE: Duration = Duration::from_secs(1);

fn probe_published_catalogue<T>(
    probe: &mut Option<Instant>,
    now: Instant,
    read: impl FnOnce() -> T,
) -> Option<T> {
    if probe.is_none_or(|at| now.duration_since(at) >= MAP_CATALOGUE_PROBE) {
        *probe = Some(now);
        Some(read())
    } else {
        None
    }
}

/// Legacy local vault path used before a profile has been resolved.
pub fn default_vault_path() -> PathBuf {
    frontend_core::scripts::paths::bot_file("vault")
}

/// Combo highlight: `None` when nothing is focused so the widget cannot
/// display index 0 as selected.
pub fn combo_index(focused: Option<&str>, names: &[String]) -> Option<usize> {
    let focused = focused?;
    names.iter().position(|x| x == focused)
}

pub use crate::input_capture::{maybe_send_click, stream_capture};

/// rs2b0t disable rule: a script is active while it holds the slot, so
/// Start and Browse (and Load) are disabled for those states.
pub fn script_active(state: ScriptRunState) -> bool {
    matches!(
        state,
        ScriptRunState::Starting
            | ScriptRunState::Running
            | ScriptRunState::Paused
            | ScriptRunState::Stopping
    )
}

/// Pause/Resume enable rule: enabled only while Running (Pause) or Paused
/// (Resume); the button label switches to "Resume" when paused.
pub fn script_pause_enabled(state: ScriptRunState) -> bool {
    matches!(
        state,
        ScriptRunState::Starting | ScriptRunState::Running | ScriptRunState::Paused
    )
}

/// Stop enable rule: enabled while active, but not while already Stopping.
pub fn script_stop_enabled(state: ScriptRunState) -> bool {
    script_active(state) && state != ScriptRunState::Stopping
}

pub(crate) enum StartupFocus {
    Restore,
    SavedProfile(String),
}

/// What a refusal on the banner waits for: the action that supplies it
/// clears the message at once ([`Session::clear_resolved_error`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ErrorNeed {
    /// A bot has the focus.
    FocusedBot,
    /// The focused bot has a script card.
    FocusedBotCard,
    /// The first save of the profile called this has finished.
    ProfileSaved(String),
}

/// A panel-owned line (audio, seeding) for `name` on the shared log.
fn slot_log(name: &str, level: Level, message: &str) {
    frontend_core::log::global().slot_line(name, Source::Host, level, message);
}

/// A panel-owned line no slot owns (vault, profile binding).
fn process_log(level: Level, message: &str) {
    frontend_core::log::global().process_line(Source::Host, level, message);
}

#[cfg(test)]
impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// Retire every slot through Quit before the window releases its GPU driver.
    pub(crate) fn retire_play(&mut self) {
        if self.play_retired {
            return;
        }
        self.play_retired = true;
        let (core, mut surface) = self.core_and_surface();
        let _ = core.submit(
            OperatorCommand::Session(SessionCommand::Quit),
            Targets::Everyone,
            &mut surface,
        );
    }
}

/// Detach the nav world only after slot threads join, so no live observe reads a cleared `pack()`.
impl Drop for Session {
    fn drop(&mut self) {
        self.release_walk_map();
        self.retire_play();
        crate::picker::set_pack(None);
    }
}

mod chooser;
mod windows;
pub use frontend_core::{FormLeave, LeavePrompt};
pub use state::{Session, SessionStartupError};
pub use windows::PanelWindow;

mod commands;
mod debug_cheats;
mod debug_tools;
mod frame_hook;
#[cfg(feature = "live-harness")]
mod live_prepare;
mod map_ops;
mod nav_paint;
mod preference_adoption;
mod preference_types;
mod preferences;
mod profile;
#[cfg(feature = "live-harness")]
mod proof_harness;
mod render_settings;
mod scripts;
mod selection;
mod setting_drafts;
mod soundfont;
mod startup;
mod state;
mod status;
mod surface;
mod vault;
mod walk_send;
mod wall_rail;
pub use self::commands::RandomGuardianSettings;
pub use self::debug_cheats::*;
use self::frame_hook::*;
use self::nav_paint::*;
pub(crate) use self::preference_types::*;
pub use self::render_settings::RasterSwitch;
pub use self::surface::*;
pub use self::walk_send::*;
