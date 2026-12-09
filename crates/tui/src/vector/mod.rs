//! Oscilloscope / vector-monitor phosphor for `tui-play --vector-demo`,
//! plus the WalkTo radar pane ([`radar`]) and the live 3D viewport
//! ([`scene`]).
//!
//! Pure intensity engine ([`phosphor`]), a braille [`widget`] with its
//! colour [`ramp`], the headed [`demo`] runner, cache-model [`model`]
//! wireframes, and game radar geometry ([`radar`]).

pub mod demo;
pub mod grid;
pub mod inventory;
pub mod model;
pub mod phosphor;
pub mod radar;
pub mod ramp;
pub mod scene;
#[cfg(test)]
pub(crate) mod test_meshes;
pub mod widget;
pub mod wire_cache;

pub use demo::{draw_scene, run_demo, run_model_demo, DemoShow, Scene};
pub use phosphor::{Beam, Phosphor, DEFAULT_TAU};
pub use radar::{draw_radar, RadarInput, RadarState};
pub use widget::VectorWidget;
