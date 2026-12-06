//! WalkTo picker: native map window over the session's baked nav world.
//! Click, search, Walk and Teleport go through the frontend core's `WalkMap`.
//! Walk needs a snapped target; debug Teleport needs Local+loopback authorization.
//! The world is injected once via `set_pack`; the picker never decodes the pack.
//!
//! The modules split the picker by domain: `locks` (nav-statics locking),
//! `pack` (the attached world), `nav_flags`/`reach` (sidecar and paint data),
//! `view` (view state and geometry), `flood`/`route` (cached overlays),
//! `chrome` (window helpers), `toolbar`/`towns`/`search` (controls),
//! `send_window`, `canvas` and `window` (the body).

mod canvas;
mod chrome;
mod flood;
mod locks;
mod nav_flags;
mod pack;
mod reach;
mod route;
mod search;
mod send_window;
mod toolbar;
mod towns;
mod view;
mod window;

pub use pack::{note_closed, set_pack};
pub use route::release_map_leases;
pub use view::{available_levels, click_to_tile, snap};
pub use window::draw_picker;

pub(crate) use chrome::ellipsize_into;
pub(crate) use nav_flags::{
    bind_profile_nav, drop_flags_sidecar, ensure_flags_sidecar, flags_sidecar_for,
};
pub(crate) use pack::pack;
pub(crate) use reach::reach_bitset;
