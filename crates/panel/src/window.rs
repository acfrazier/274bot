//! Panel-owned winit + wgpu + dear-imgui window loop. Device setup runs on a worker while the
//! event loop keeps pumping; the stack is rebuilt on render errors.
//!
//! An OS-destroyed window drops the stack and exits: winit's X11 backend unwraps `XGetGeometry`
//! (`BadDrawable`) if a later redraw in the same pump still holds the `Window`. Sizing uses
//! ImGui's cached display size instead of `Window::inner_size`.

#[path = "work_area.rs"]
mod work_area;
pub(crate) use work_area::fit_window_to_work_area;

#[path = "ime.rs"]
mod ime;

#[cfg(feature = "render-diagnostics")]
#[path = "window_diagnostics.rs"]
mod window_diagnostics;

mod app;
pub(crate) mod capture;
mod clamp;
mod config;
mod error;
mod font;
mod frame;
mod gpu;
mod gpu_state;
mod pacing;
mod shot_state;
mod shot_state_actor;
mod shot_state_readback;
mod shot_state_record;
mod shot_state_terminal;

#[cfg(feature = "render-test-hooks")]
pub mod test_hooks;

pub use app::run;
#[cfg(feature = "live-harness")]
pub(crate) use capture::CAPTURE_NAME_BYTES;
pub use capture::{ActorCaptureFence, CaptureError, ShotCapture, ShotRequest, ShotStatus};
pub use clamp::{clamp_inner_size, clamp_outer_position};
pub use config::{DockingConfig, PanelConfig, RedrawMode, Theme};
pub use error::PanelError;
pub use gpu::Gpu;
pub use pacing::UiPacing;
pub use shot_state::ShotState;

#[cfg(test)]
pub(crate) fn test_imgui_context() -> dear_imgui_rs::Context {
    gpu_state::create_panel_imgui_context()
}
