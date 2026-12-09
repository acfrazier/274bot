//! `TuiApp`: view model for the headless panel. The binary copies the
//! shared projection and the focused bot's snapshot each frame, hands the
//! app keys and mouse events, and dispatches the returned [`AppAction`]
//! onto the shared operator session. This module owns app state and
//! per-pane behaviour (map, script, chat); `input` routes events, `shell`
//! draws the responsive layout, `overlay` owns help, the palette and
//! confirmations, and CI renders the panes with `TestBackend`.

mod arrange;
mod chat;
mod construct;
mod draw;
mod focus;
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

pub use draw::ServersOverlay;
pub(crate) use draw::{draw_map_inactive, map_info_lines, render_info};
pub use look::Look;
pub use types::{
    wasd_target, AppAction, ChatData, ErrorNeed, MapCatalogueStatus, MapMode, Refusal,
    SettingFeedback, TuiApp, WalkSendMode, WalkSendRow, WalkSendState,
};
pub(crate) use types::{PendingSettings, ZoneScroll};
