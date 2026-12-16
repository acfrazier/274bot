//! Panel shell: docking enabled, multi-viewport disabled, amber chrome,
//! running on the panel-owned window loop in `crate::window`.

pub use std::cell::RefCell;
pub use std::collections::HashMap;
pub use std::path::{Path, PathBuf};
pub use std::rc::Rc;
pub use std::sync::{Arc, LazyLock};
pub use std::time::{Duration, Instant, SystemTime};

pub use crate::chrome::{
    button_cells, button_cells_min, button_row_layout, equal_button_width, move_heading,
    multibox_tooltip, resolve_heading_order, BUTTON_GAP, CONFIG_HOST_ROW, CONFIG_MIN,
    CONFIG_SCRIPT_ROW, MIN_BUTTON, SCRIPT_ROW,
};
pub use crate::focus::{
    draw_for_slot, full_rate_for, should_capture, should_draw, world_wanted_for_slot,
};
pub use crate::game_view::GameView;
pub use crate::grid::grid_cells;
#[cfg(feature = "live-harness")]
pub use crate::headed_record::{HeadedRecord, RecordFinish, RecordFrame, SettingState, StepInfo};
pub use crate::overlay::{PathOverlay, QueueCards};
pub use crate::paint::PaintOverlay;
pub use crate::picker;
use crate::rail::draw_status_dot;
pub use crate::rail::{
    light_rgb, next_os_window_size, os_window_size, rail_preview_open, rail_split_ratio,
    PreviewFocus, PreviewSurface, RailOpenState, BASE_WINDOW_H, BASE_WINDOW_W, FOLD_GLYPH, RAIL_W,
    REMOVE_GLYPH, TILE_H, TILE_W, UNFOLD_GLYPH,
};
#[cfg(feature = "js")]
pub use crate::script_picker::card_transpile_label;
pub use crate::script_picker::{
    self, card_columns, card_desc_height, card_kind_source, card_rect_activated, card_width,
    chip_frame_padding, chip_text_color, chip_wraps, display_category, move_category,
    overlay_first_pos, title_clip_width, CardMouse, CARD_GAP, CARD_MIN_W, SCRIPTS_FIRST_H,
    SCRIPTS_FIRST_W,
};
#[cfg(any(feature = "js", feature = "luau"))]
pub use crate::script_picker::{
    centered_row_x, dialog_date_color, format_mtime, DateRowState, DialogMode, FILE_DIALOG_FIRST_H,
    FILE_DIALOG_FIRST_W, GLYPH_CHEVRON, GLYPH_FILE, GLYPH_FOLDER,
};
pub use crate::walk_map::WalkMapRenderer;
pub use crate::window::{self, Gpu, RedrawMode, ShotStatus, Theme};
pub use dear_imgui_rs::internal::RawWrapper;
pub use dear_imgui_rs::{
    ChildFlags, ColorDisplayMode, ComboBoxOptions, ComboBoxPreviewMode, Condition, ContextId,
    DockLayout as ImGuiDockLayout, DockLayoutApply, DockNodeFlags, DockSplit, DragDropTargetFlags,
    Id, Key, MouseButton, StyleColor, StyleVar, TreeNodeFlags, Ui, WindowClass,
    WindowClassDockNodeFlags, WindowFlags, WindowKey,
};
#[cfg(any(feature = "js", feature = "luau"))]
pub use dear_imgui_rs::{TableColumnFlags, TableFlags};
pub use frontend_core::launch::{
    Passphrase, PreparationCompletion, PreparationJob, ProfilePreparation, ProgressStage,
    ProgressUnit, ProgressView, ValidationJob, ValidationPending,
};
pub use frontend_core::lock_order::Mutex;
pub use frontend_core::process::debug_enabled;
pub use frontend_core::scripts::paths::resolve_category_order;
pub use frontend_core::surface::map_image_to_applet;

use crate::input_capture::{
    discard_unconsumed_native_capture, game_image_hovered, KeyboardOwner, MouseButtons, MouseFrame,
    MouseTarget, PaintMouseGate,
};
pub use crate::input_capture::{stream_capture, CaptureButtons, ImageHover};
pub use crate::session::{
    debug_dest_cheats, debug_main_buttons_for, debug_maxme_cheats, script_active,
    script_pause_enabled, script_stop_enabled, PanelWindow, Session,
};
pub use crate::theme::{
    applet_offset, apply_amber, apply_amber_current, fit_applet, game_window_title, native_applet,
    panel_scale, panel_split_ratio, scale_px, scale_size, ui_scale, ACCENT, ACCENT_HOVER, BG,
    DOCKHOST_PADDING, ERROR, GREEN, PANEL_WIDTH, PANEL_WINDOW, RAIL_WINDOW, TEXT, TEXT_DIM, WARN,
};
pub use frontend_core::command::DrawSwitch;
pub use frontend_core::resources::{background_ack_text, format_background, format_bots};
#[cfg(feature = "js")]
pub use frontend_core::scripts::CardSource;
pub use frontend_core::scripts::{
    format_setting_value, BrowseCard, CompiledCardId, PaintFrame, SchemaRef, ScriptChoice,
    ScriptRunState, SettingView,
};
pub use frontend_core::{
    FleetOrder, FleetRow, LogoutEligibility, OperatorCommand, Phase, ProfileIdentity, ReorderOp,
    ResourceView, Setting, SettingStatus, Targets,
};

#[cfg(feature = "live-harness")]
#[path = "live_harness.rs"]
mod live_harness;
#[cfg(feature = "live-harness")]
use live_harness::*;

mod account;
mod args;
mod config_sections;
mod debug_ui;
mod dialogs;
mod dock;
#[cfg(any(feature = "js", feature = "luau"))]
mod file_dialog;
mod frame;
mod game_surface;
mod nav_window;
mod panel_pane;
#[cfg(feature = "js")]
mod profile_import_ui;
mod profiles_window;
mod rail_pane;
#[cfg(feature = "live-harness")]
mod recording;
mod run;
mod script_browse;
mod script_params;
mod script_prefs;
mod settings_windows;
#[cfg(feature = "live-harness")]
mod shots;
mod startup;
mod status_log;
mod widgets;
use self::account::*;
pub use self::args::*;
pub(crate) use self::config_sections::*;
use self::debug_ui::*;
pub use self::dialogs::*;
use self::dock::*;
#[cfg(any(feature = "js", feature = "luau"))]
use self::file_dialog::*;
use self::frame::*;
use self::game_surface::*;
use self::nav_window::*;
use self::panel_pane::*;
#[cfg(feature = "js")]
use self::profile_import_ui::*;
pub(crate) use self::profiles_window::*;
pub use self::rail_pane::*;
#[cfg(feature = "live-harness")]
use self::recording::*;
pub use self::run::*;
use self::script_browse::*;
use self::script_params::*;
use self::script_prefs::*;
use self::settings_windows::*;
#[cfg(feature = "live-harness")]
use self::shots::*;
use self::startup::*;
use self::status_log::*;
use self::widgets::*;

/// Docking on, viewports off, amber CRT, VSync-paced when active and low-CPU
/// sleeping when idle. `auto_dockspace` is off: the panel owns the game/panel split.
pub fn runner_config() -> window::PanelConfig {
    window::PanelConfig {
        window_title: "bot".into(),
        window_size: (BASE_WINDOW_W as f64, BASE_WINDOW_H as f64),
        clear_color: BG,
        theme: Some(Theme::Dark),
        redraw: RedrawMode::VSync,
        prefer_wayland_mailbox: true,
        ini_filename: None,
        restore_previous_geometry: false,
        docking: window::DockingConfig {
            enable: true,
            auto_dockspace: false,
            dockspace_flags: dock_flags(),
            ..Default::default()
        },
        io_config_flags: Some(dear_imgui_rs::ConfigFlags::DOCKING_ENABLE),
        ..Default::default()
    }
}

/// Apply the panel's single physical layout scale to ImGui's style and font.
/// Call on an unscaled theme style; monitor changes restore that baseline first.
pub fn apply_ui_scale(style: &mut dear_imgui_rs::Style, dpi: f32) {
    let scale = panel_scale(dpi);
    style.set_font_scale_dpi(scale);
    // SAFETY: `style` is the live ImGuiStyle owned by the context; ScaleAllSizes
    // mutates only that structure using the Dear ImGui API.
    unsafe {
        dear_imgui_rs::sys::ImGuiStyle_ScaleAllSizes(style.raw_mut(), scale);
    }
}

fn scaled_button_row_layout(ui: &Ui, avail: f32, count: usize) -> (f32, bool) {
    let scale = ui_scale(ui);
    let (width, stack) = button_row_layout(avail / scale, count);
    (width * scale, stack)
}

fn scaled_button_cells(ui: &Ui, avail: f32, count: usize) -> Vec<(f32, bool)> {
    let scale = ui_scale(ui);
    button_cells(avail / scale, count)
        .into_iter()
        .map(|(width, same_line)| (width * scale, same_line))
        .collect()
}

fn scaled_button_cells_min(ui: &Ui, avail: f32, count: usize, min_width: f32) -> Vec<(f32, bool)> {
    let scale = ui_scale(ui);
    button_cells_min(avail / scale, count, min_width)
        .into_iter()
        .map(|(width, same_line)| (width * scale, same_line))
        .collect()
}
/// Initialize amber chrome and base sizes before the monitor scale is applied.
fn amber_style(ctx: &mut dear_imgui_rs::Context) {
    let style = ctx.style_mut();
    style.set_scrollbar_size(crate::theme::THIN_SCROLLBAR_SIZE);
    style.set_scrollbar_rounding(crate::theme::THIN_SCROLLBAR_ROUNDING);
    apply_amber(style, &crate::theme::ChromeColors::default());
}

#[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
#[derive(Clone, Copy, PartialEq, Eq)]
struct FilePresentedFrame {
    request_id: u64,
    generation: u64,
    session: u64,
    tick: u64,
}

#[cfg(feature = "live-harness")]
struct PendingShotWrite {
    label: String,
    job: frontend_core::live::EvidenceJob,
    #[cfg(feature = "scenario-luau")]
    file_path: Option<PathBuf>,
}

/// Per-frame panel state: lazily-created game texture and the session (vault,
/// running slots, focus).
struct PanelState {
    #[cfg(feature = "memory-profile")]
    memory: Option<frontend_core::bench::BenchRun>,
    game_view: Option<GameView>,
    session: Session,
    keyboard: KeyboardOwner,
    /// Press-origin routing for captured mouse buttons at the paint
    /// boundary, shared by the single-bot pane and the grid pane.
    mouse_gate: PaintMouseGate,
    dock_layout: Option<AppliedDockLayout>,
    panel_dock_node: Option<Id>,
    last_upload: Option<(String, u64)>,
    /// Focus to restore after sequenced pair terminal captures.
    #[cfg(feature = "live-harness")]
    pair_capture_restore: Option<String>,
    /// Cached queue-card overlay for the focused slot (see `overlay`).
    overlay: PathOverlay,
    /// Cached queue cards over the Grid's Images, one per queued bot.
    queue_cards: QueueCards,
    /// Cached script-paint overlay over the Game chatbox (see `paint`).
    paint: PaintOverlay,
    /// One cached tile texture per wall member (blitted at TILE_W×TILE_H).
    views: HashMap<String, TileView>,
    /// Cap strings for the rail and grid, parallel to `session.fleet_model.rows()`; rebuilt only
    /// when the rows generation moves.
    fleet_labels: Vec<CapLabels>,
    fleet_generation: Option<u64>,
    /// `Not loaded (N)###not-loaded`, rebuilt when the model's generation
    /// moves.
    not_loaded_label: String,
    not_loaded_generation: Option<u64>,
    /// Last resource sample reported under `BOT_DEBUG`.
    debug_resources: u64,
    /// Headed `--live` watch (`null_raster`, `stress50`, `stress50_full`,
    /// `script_<name>`) or `--smoke`; `None` interactive.
    #[cfg(feature = "live-harness")]
    live: Option<LiveHarness>,
    /// OS window: MultiBox resizes its inner size when the rail covers or leaves the 765×503 blit.
    os_window: Option<Arc<dyn OsWindow>>,
    /// Rail need last fitted by [`ensure_window_fits`]. A work-area clamp keeps the window short,
    /// so the fit runs again only when the need changes.
    last_fit_need: Option<(f32, f32)>,
    /// Whole-window shot coordination: the scenario sink (slot thread)
    /// → the render readback (`window::ShotState`) → the shot files.
    shot_state: Arc<Mutex<crate::window::ShotState>>,
    /// Per-run shot dir (`~/.274bot/smoke/<runId>`), created on demand.
    #[cfg(feature = "live-harness")]
    shot_dir: Option<PathBuf>,
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    file_shots: Vec<frontend_core::launch::FileShotRequest>,
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    file_presented: Option<FilePresentedFrame>,
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    file_promoted: Option<(frontend_core::launch::FileShotRequest, FilePresentedFrame)>,
    /// One metadata-only completion handle; the shared writer owns the raw
    /// pixels and process readback permit until durable completion.
    #[cfg(feature = "live-harness")]
    shot_write: Option<PendingShotWrite>,
    /// Headed recording (`HEADED_RECORD=1`): whole-window frames into `<shot_dir>/record.mp4`,
    /// with step and settings sidecars. Finalized on PASS/FAIL and on `Drop` (mp4 stays playable).
    #[cfg(feature = "live-harness")]
    record: HeadedRecord,
    /// One application-owned WalkTo map renderer (not per bot).
    walk_map: WalkMapRenderer,
}

#[cfg(feature = "scenario-luau")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilePurpose {
    Standard,
    Smoke,
    Qualify,
}

/// One rail/grid tile's GPU texture (uploaded when the slot's `FrameBuf`
/// hands a new frame to `take`).
struct TileView {
    view: GameView,
}

/// One fleet row's rail/grid cap strings, rebuilt with the rows.
#[derive(Default)]
struct CapLabels {
    /// `name: brief###cap`, the select label (stable ID).
    title: String,
    /// The active public world number, empty for a local profile.
    world: String,
    /// `wN · brief`, the world marker's tooltip.
    world_tip: String,
}

/// Drop rail/grid `GameView`s that are not painting. Dispose, not unbind: unbinding keeps the
/// 765×503 texture, which Metal pads to 8 MB.
fn dispose_idle_views(
    views: &mut HashMap<String, TileView>,
    gpu: &mut Gpu,
    keep: impl Fn(&str) -> bool,
) {
    let drop_names: Vec<String> = views
        .keys()
        .filter(|name| !keep(name.as_str()))
        .cloned()
        .collect();
    for name in drop_names {
        if let Some(tv) = views.remove(&name) {
            tv.view.dispose(gpu);
        }
    }
}

impl PanelState {
    fn with_session(session: Session, shot_state: Arc<Mutex<crate::window::ShotState>>) -> Self {
        let mut state = Self {
            #[cfg(feature = "memory-profile")]
            memory: None,
            game_view: None,
            session,
            keyboard: KeyboardOwner::default(),
            mouse_gate: PaintMouseGate::default(),
            dock_layout: None,
            panel_dock_node: None,
            last_upload: None,
            #[cfg(feature = "live-harness")]
            pair_capture_restore: None,
            overlay: PathOverlay::new(),
            queue_cards: QueueCards::default(),
            paint: PaintOverlay::new(),
            views: HashMap::new(),
            fleet_labels: Vec::new(),
            fleet_generation: None,
            not_loaded_label: String::new(),
            not_loaded_generation: None,
            debug_resources: 0,
            #[cfg(feature = "live-harness")]
            live: None,
            os_window: None,
            last_fit_need: None,
            shot_state,
            #[cfg(feature = "live-harness")]
            shot_dir: None,
            #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
            file_shots: Vec::new(),
            #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
            file_presented: None,
            #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
            file_promoted: None,
            #[cfg(feature = "live-harness")]
            shot_write: None,
            #[cfg(feature = "live-harness")]
            record: HeadedRecord::from_env(),
            walk_map: WalkMapRenderer::new(),
        };
        #[cfg(feature = "live-harness")]
        if state.record.enabled() {
            state.session.watch_setting_events();
        }
        #[cfg(not(feature = "live-harness"))]
        let _ = &mut state;
        state
    }

    /// Rebuild the rail and grid cap strings only when the fleet model's rows changed.
    fn sync_fleet(&mut self) {
        use std::fmt::Write as _;
        let model = &self.session.fleet_model;
        if self.fleet_generation != Some(model.rows_generation()) {
            self.fleet_generation = Some(model.rows_generation());
            self.fleet_labels
                .resize_with(model.rows().len(), CapLabels::default);
            for (row, labels) in model.rows().iter().zip(&mut self.fleet_labels) {
                labels.title.clear();
                let _ = write!(labels.title, "{}: {}###cap", row.name(), row.brief());
                labels.world.clear();
                labels.world_tip.clear();
                if let Some(number) = row.world() {
                    let _ = write!(labels.world, "{number}");
                    let _ = write!(labels.world_tip, "w{number} · {}", row.brief());
                }
            }
        }
        if self.not_loaded_generation != Some(model.generation()) {
            self.not_loaded_generation = Some(model.generation());
            self.not_loaded_label.clear();
            let _ = write!(
                self.not_loaded_label,
                "Not loaded ({})###not-loaded",
                model.counts().shown_unloaded()
            );
        }
    }

    /// Under `BOT_DEBUG`, report each new resource sample (1 Hz) with the
    /// game image's present counters.
    fn debug_resources(&mut self) {
        let generation = self.session.core.resource_generation();
        if !debug_enabled() || generation == self.debug_resources {
            return;
        }
        self.debug_resources = generation;
        let view = self.session.core.resources();
        eprintln!("[panel] ram={} bots={}", view.ram().text(), view.bots());
        if let Some(view) = self.game_view.as_ref() {
            let s = view.present_stats;
            eprintln!(
                "[panel] present pixmap={} tex={} bind_noop={} bind_rereg={}",
                s.pixmap, s.tex, s.bind_noop, s.bind_rereg
            );
        }
    }
}

fn new_shot_state() -> Arc<Mutex<crate::window::ShotState>> {
    let mut shots = crate::window::ShotState::default();
    let metadata = std::env::var("T44_CAPTURE_METADATA_BYTES")
        .ok()
        .and_then(|value| value.parse::<std::num::NonZeroUsize>().ok());
    let timeout_ms = std::env::var("T44_CAPTURE_READBACK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<std::num::NonZeroU64>().ok());
    if let (Some(metadata), Some(timeout_ms)) = (metadata, timeout_ms) {
        if let Err(error) =
            shots.configure_capture_policy(metadata, Duration::from_millis(timeout_ms.get()))
        {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                "capture policy configuration refused: {error}"
            );
        }
    }
    Arc::new(Mutex::new(shots))
}

/// A live exit polls the independent recorder while continuing normal UI
/// frames. The supervisor owns its deadline; this path never waits on IO.
#[cfg(feature = "live-harness")]
pub(super) fn finish_recording_for_exit(
    record: &mut HeadedRecord,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> bool {
    record.finish();
    match record.poll_finish(Instant::now()) {
        RecordFinish::Finalizing => false,
        RecordFinish::Idle | RecordFinish::Complete => true,
        status @ (RecordFinish::TimedOut | RecordFinish::Failed) => {
            terminal_failure
                .lock()
                .expect("terminal_failure lock is never poisoned")
                .get_or_insert_with(|| {
                    window::PanelError::LiveHarnessFailure(format!(
                        "headed recording finalization failed: {status:?}"
                    ))
                });
            true
        }
    }
}
