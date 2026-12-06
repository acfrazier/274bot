//! Script section of the side panel and the script browse window.
//!
//! The modules split by domain: `section` (the side-panel script controls and
//! their rs2b0t disable rules), `categories` (the Browse category chips and
//! their drag-and-drop reorder), `cards` (one script card and the card grid)
//! and `window` (the Browse window body, its JS sections and the window shell).

mod cards;
mod categories;
mod section;
mod window;
pub(crate) use section::script_section;
pub(crate) use window::browse_window;
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) use window::load_refusal_detail;
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) use window::overlay_spawn_pos;
