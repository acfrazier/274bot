//! A running script's paint frame as the front ends draw it (T3.3):
//! borrowed views over the frame the slot already holds, so a draw clones
//! nothing, plus the canvas rasterizer and a reusable cache of the last
//! drawn canvas.
//!
//! A frame from the standard paint-controls helper also advertises the
//! host's own Pause/Resume and Stop controls under fixed ids. This module
//! owns their meaning: the label follows the run's lifecycle state read
//! with the frame, and activating one yields a [`PaintInput`] bound to the
//! displayed profile, run, frame generation and action. The command seam
//! checks that binding again before it issues the existing Pause, Resume or
//! Stop row (`session::commands`), so a late click never controls another
//! profile or a replacement run, and never turns a Pause into a Resume.

mod canvas;
mod controls;
mod run;
mod views;

pub use canvas::{map_applet_rect, CanvasCache, CanvasOps, CanvasRaster};
pub use controls::PaintControl;
pub(crate) use controls::{advertises_any_control, advertises_control, is_host_control};
pub(crate) use run::{ControlActivation, PaintRun, RunToken};
pub use views::{ChromeBandView, PaintButtonView, PaintFrame, PaintView};
