//! Sidecar rail chrome: window geometry, the tile size, and the colour of
//! each member's status dot (its [`Light`] comes from the shared fleet row).

use dear_imgui_rs::Ui;
use frontend_core::Light;

/// Base logical width of the MultiBox sidecar at 100% scale.
pub const RAIL_W: f32 = 264.0;
/// Base logical tile draw size inside the rail, at 100% scale.
pub const TILE_W: f32 = 236.0;
pub const TILE_H: f32 = 155.0;
/// Default OS inner width without the rail (game + panel), in logical px.
pub const BASE_WINDOW_W: f32 = 1120.0;
/// Default OS inner height in logical px.
pub const BASE_WINDOW_H: f32 = 580.0;

/// Minimum inner size so the native 765×503 blit is not covered by the
/// 330px panel (and the 264px rail when open).
pub fn os_window_size(rail_open: bool) -> (f32, f32) {
    (
        BASE_WINDOW_W + if rail_open { RAIL_W } else { 0.0 },
        BASE_WINDOW_H,
    )
}

/// The rail's open state across a window resize: what it was before and
/// what it is now.
pub struct RailOpenState {
    /// Whether the rail was open before the toggle.
    pub rail_was_open: bool,
    /// Whether the rail is open now.
    pub rail_open: bool,
}

/// Next OS inner size when the rail opens or closes. Opening grows to
/// at least the rail-open minimum. Closing subtracts [`RAIL_W`] (the
/// MultiBox strip on the 274bot panel) and never goes below the
/// closed minimum — a window the operator stretched keeps the extra.
pub fn next_os_window_size(current: (f32, f32), state: RailOpenState) -> (f32, f32) {
    let (need_w, need_h) = os_window_size(state.rail_open);
    if state.rail_was_open && !state.rail_open {
        ((current.0 - RAIL_W).max(need_w), current.1.max(need_h))
    } else {
        (current.0.max(need_w), current.1.max(need_h))
    }
}

/// Rail split so the sidecar stays [`RAIL_W`] × `scale` physical px.
pub fn rail_split_ratio(window_w: f32, scale: f32) -> f32 {
    (RAIL_W * scale / window_w.max(1.0)).clamp(0.05, 0.85)
}

/// Remove glyph (U+2717), drawn in `theme::ERROR` red.
pub const REMOVE_GLYPH: &str = "\u{2717}";
/// Fold the rail blit (squash the head). Operator may swap; see spec.
pub const FOLD_GLYPH: &str = "\u{2582}";
/// Unfold the rail blit (raise the head).
pub const UNFOLD_GLYPH: &str = "\u{2585}";

/// The cap dot's fill colour for a row's light (amber CRT palette).
pub fn light_rgb(light: Light) -> [f32; 4] {
    match light {
        Light::Grey => crate::theme::TEXT_DIM,
        Light::Red => crate::theme::ERROR,
        Light::Yellow => crate::theme::ACCENT,
        Light::Green => crate::theme::GREEN,
    }
}
/// Five filled squares in the U+2059 quincunx pattern for a member's light.
/// The marker consumes one text line and does not depend on font coverage.
/// The squares share one physical size and pitch, so the gaps are equal and
/// the layout mirrors exactly around the marker centre at any scale.
/// Edges are whole physical pixels, matching the fractional-scale layout.
pub(crate) fn status_dot_rects(
    x: f32,
    y: f32,
    width: f32,
    line_h: f32,
    scale: f32,
) -> [[f32; 4]; 5] {
    const DOT_SIZE: f32 = 3.0;
    // 4px logical pitch (1px gap at 1x) keeps the 2*pitch+size extent inside
    // both the 3270 and the test-default line heights at 1x..2x.
    const DOT_PITCH: f32 = 4.0;
    const DOT_EXTENT_LOGICAL: f32 = DOT_PITCH * 2.0 + DOT_SIZE;
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let size = (DOT_SIZE * scale).round().max(1.0);
    // A shared pitch keeps every gap at `pitch - size`; the `max` only
    // guards degenerate scales, the 1x..2x layouts always clear it.
    let pitch = (DOT_PITCH * scale).round().max(size + 1.0);
    // Integer logical margins, snapped after scaling like the old fractional
    // layout: no `.5` logical offset gets magnified by the scale, so 1x..2x
    // stay within a pixel of the 1x baseline. `floor` keeps the marker
    // inside the line for both fonts; margins may differ by a pixel, the
    // squares themselves still mirror exactly.
    let left_log = ((width / scale - DOT_EXTENT_LOGICAL) * 0.5)
        .floor()
        .max(0.0);
    let top_log = ((line_h / scale - DOT_EXTENT_LOGICAL) * 0.5)
        .floor()
        .max(0.0);
    let origin = [
        (x + left_log * scale).round(),
        (y + top_log * scale).round(),
    ];
    let square = |col: f32, row: f32| {
        let min = [origin[0] + col * pitch, origin[1] + row * pitch];
        [min[0], min[1], min[0] + size, min[1] + size]
    };
    [
        square(0.0, 0.0),
        square(2.0, 0.0),
        square(1.0, 1.0),
        square(0.0, 2.0),
        square(2.0, 2.0),
    ]
}
pub(crate) fn draw_status_dot(ui: &Ui, light: Light, width: f32) {
    let scale = crate::theme::scale_px(ui, 1.0);
    let [x, y] = ui.cursor_screen_pos();
    let line_h = ui.text_line_height();
    let colour = light_rgb(light);
    {
        let draw_list = ui.get_window_draw_list();
        for [x0, y0, x1, y1] in status_dot_rects(x, y, width, line_h, scale) {
            draw_list
                .add_rect([x0, y0], [x1, y1], colour)
                .filled(true)
                .build();
        }
    }
    ui.dummy([width, line_h]);
}

/// The focus state a rail tile's preview decision depends on.
pub struct PreviewFocus {
    /// Whether this tile's member is the focused member (callers read it
    /// under the focus lock).
    pub is_focused: bool,
    /// Whether the wall only renders the selected member.
    pub only_selected: bool,
}

/// Where a rail tile draws its blit.
pub enum PreviewSurface {
    /// The Game pane's grid tile.
    Grid,
    /// The MultiBox sidecar rail tile.
    Rail,
}

/// Whether this rail/grid tile shows its blit. Sidecar + `only_selected` stays
/// cap-only; grid + `only_selected` keeps the focused blit only (the grid *is*
/// the Game pane). Default: grid keeps every blit; the sidecar folds the
/// focused member (the Game pane already shows it).
pub fn rail_preview_open(
    name: &str,
    focus: PreviewFocus,
    surface: PreviewSurface,
    preview: &std::collections::HashMap<String, bool>,
) -> bool {
    let grid = matches!(surface, PreviewSurface::Grid);
    if focus.only_selected && !(grid && focus.is_focused) {
        return false;
    }
    preview
        .get(name)
        .copied()
        .unwrap_or(grid || !focus.is_focused)
}
