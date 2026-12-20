//! Frame drawing entry points and renderer modules.

mod animation;
mod camera;
mod chat;
mod entities;
mod frame;
mod game;
mod iface;
mod minimap;
mod overlays;
mod projection;
mod sidebar;
#[cfg(test)]
mod texture_anim_tests;
mod title;

pub(crate) use camera::CamFollowArgs;
pub(crate) use projection::get_av_h;
pub use projection::{npc_overlay_box, project_area_game};

#[cfg(test)]
#[path = "draw_377_tests.rs"]
mod draw_377_tests;
