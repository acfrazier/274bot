//! `tui-play --tern` (experimental): the cockpit over the Tern Surface
//! Protocol. Tern draws native tables, tabs, meters and buttons from a tree
//! this module describes; the 3D viewport and the inventory are SVG blobs
//! drawn from the same scene, camera, wireframes and picking the Ratatui
//! panes use. Every pointer action runs the app's own paths ([`intent`]).
//!
//! The protocol client, `tern-sdk`, needs a toolchain newer than the pinned
//! one, so the view, the key map and the demo are built with the `tern`
//! feature, and so is the event loop (`loop_run.rs`, a module of the
//! binary's `bin` because it drives the session); the scene, the palette,
//! the thumbnails, the cockpit facts and the intents do not depend on it.

pub mod cockpit;
pub mod intent;
pub mod palette;
pub mod svg_inventory;
pub mod svg_scene;
pub mod viewport;

#[cfg(feature = "tern")]
pub mod demo;
#[cfg(feature = "tern")]
pub mod keys;
#[cfg(feature = "tern")]
pub mod style;
#[cfg(feature = "tern")]
pub mod view;

#[cfg(all(test, feature = "tern"))]
mod test_session;
#[cfg(test)]
mod test_support;
