//! Game and grid panes, mouse capture and tile clicks.
//!
//! The modules split by domain: `capture` (the shared mouse-capture call and
//! the script-paint overlay), `present` (moving a presented actor frame into
//! its view and the capture sidecar builders) and `pane` (the single-bot and
//! grid Game panes plus the fleet tile-click bookkeeping).

mod capture;
mod pane;
mod present;
pub(crate) use pane::{apply_tile_click, game_window, tile_shown, TileClick};
#[cfg(feature = "scenario-luau")]
pub(crate) use present::pending_file_request;
pub(crate) use present::{build_actor_sidecar, present_actor_frame, ActorFrameDelivery};
