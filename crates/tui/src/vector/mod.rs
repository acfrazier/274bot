//! Oscilloscope / vector-monitor phosphor for `tui-play --vector-demo`,
//! plus the WalkTo radar pane ([`radar`]).
//!
//! Pure intensity engine ([`phosphor`]), a braille [`widget`], the headed
//! [`demo`] runner, cache-model [`model`] wireframes, and game radar
//! geometry ([`radar`]).

pub mod demo;
pub mod model;
pub mod phosphor;
pub mod radar;
pub mod widget;

pub use demo::{draw_scene, run_demo, run_model_demo, Scene};
pub use phosphor::{Beam, Phosphor, DEFAULT_TAU};
pub use radar::{draw_radar, RadarInput, RadarState};
pub use widget::VectorWidget;

