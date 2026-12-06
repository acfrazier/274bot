//! Work-area clamping for requested sizes and outer positions.

use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use super::work_area;

/// Clamp a requested size into a work area, in matching units. A request
/// larger than the area comes back as the area; a fitting size is
/// untouched. A degenerate area (non-positive) keeps the request floored
/// at 1 px, so a bogus monitor report never collapses the window to zero.
pub fn clamp_inner_size(requested: (f64, f64), work_area: (f64, f64)) -> (f64, f64) {
    (
        clamp_dim(requested.0, work_area.0),
        clamp_dim(requested.1, work_area.1),
    )
}

fn clamp_dim(requested: f64, max: f64) -> f64 {
    if max > 0.0 {
        requested.min(max).max(1.0)
    } else {
        requested.max(1.0)
    }
}

/// Clamp a window outer position so the frame stays inside the work area,
/// in matching units. A frame larger than the area pins to the area
/// origin, so its top-left — title bar and close box — stays reachable.
/// A secondary monitor's offset origin is honored through `area_origin`.
pub fn clamp_outer_position(
    pos: (f64, f64),
    size: (f64, f64),
    area_origin: (f64, f64),
    area_size: (f64, f64),
) -> (f64, f64) {
    (
        clamp_pos(pos.0, size.0, area_origin.0, area_size.0),
        clamp_pos(pos.1, size.1, area_origin.1, area_size.1),
    )
}

fn clamp_pos(pos: f64, size: f64, origin: f64, area: f64) -> f64 {
    if size >= area {
        return origin;
    }
    let lo = origin;
    let hi = (origin + area - size).max(lo);
    pos.min(hi).max(lo)
}

/// Fit a freshly created panel window into the monitor work area: shrink
/// an oversized launch size and pull an off-screen origin back so the
/// title bar stays reachable. Same provider and glue as rail grow. The
/// layout's own minimum sizes are untouched — only the OS frame is
/// constrained. Best-effort: an unknown work area leaves the window as
/// created.
pub(super) fn fit_new_window(window: &Window, event_loop: &ActiveEventLoop) {
    let scale = window.scale_factor();
    let logical: LogicalSize<f64> = window.inner_size().to_logical(scale);
    work_area::fit_window(window, (logical.width, logical.height), Some(event_loop));
}
