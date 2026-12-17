//! `TuiApp`: view model for the headless panel. The binary copies the
//! shared projection and the focused bot's snapshot each frame, hands the
//! app keys and mouse events, and dispatches the returned [`AppAction`]
//! onto the shared operator session. This module owns app state and
//! per-pane behaviour (map, script, chat); `input` routes events, `shell`
//! draws the responsive layout, `overlay` owns help, the palette and
//! confirmations, and CI renders the panes with `TestBackend`.

mod actions;
mod arrange;
mod chat;
mod compass;
mod construct;
mod draw;
mod focus;
mod frame_text;
mod interact;
mod interact_menu;
mod look;
mod map;
mod map_catalog;
#[cfg(all(test, feature = "js"))]
mod picker_tests;
mod prefs;
mod scene;
mod script;
mod script_browse;
mod types;
mod walk;

pub use actions::*;
pub use compass::wasd_step;
pub use draw::ServersOverlay;
pub(crate) use draw::{draw_map_inactive, map_info_lines, render_info};
pub(crate) use frame_text::{FrameText, StatusSplit};
pub use interact::{Control, Interaction};
pub use interact_menu::{ActKind, GameAct, SceneAct, SceneRow};
pub use look::Look;
pub use scene::HEADLESS_VIEWPORT_BANNER;
pub use types::{
    AppAction, ChatData, ErrorNeed, FriendlySettingsRequest, MapCatalogueStatus, MapMode, Refusal,
    SettingFeedback, TuiApp, WalkSendMode, WalkSendRow, WalkSendState,
};
pub(crate) use types::{PendingSettings, ZoneScroll};
