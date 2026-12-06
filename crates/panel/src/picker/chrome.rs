//! WalkTo window chrome: window/canvas flags, footer labels and captions,
//! status formatting, action gating, and the shared text/checkbox measuring helpers.

use dear_imgui_rs::{Ui, WindowFlags};
use frontend_core::walk_map::WalkSelection;
use nav_planner::tile::Tile;

/// No docking. The window must not take the wheel (it zooms the map); the bar is hidden.
/// `.opened` supplies the title-bar ✕.
pub(crate) fn walkto_window_flags() -> WindowFlags {
    WindowFlags::NO_DOCKING
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_SCROLL_WITH_MOUSE
        | WindowFlags::NO_COLLAPSE
}

/// Canvas child: wheel capture, no scrollbar; the InvisibleButton fills it for hover.
pub(crate) fn walkto_canvas_flags() -> WindowFlags {
    WindowFlags::NO_SCROLLBAR | WindowFlags::NO_SCROLL_WITH_MOUSE
}

/// Window-relative X so a `width`-wide cluster sits on the content-region
/// right edge. `cursor_x + avail_x` is that edge in imgui window coords.
pub(crate) fn right_align_x(cursor_x: f32, avail_x: f32, width: f32) -> f32 {
    cursor_x + avail_x - width
}

/// Footer labels: Send sits next to Walk; Teleport only when authorized.
pub(crate) fn walkto_footer_labels(teleport: bool) -> &'static [&'static str] {
    if teleport {
        &["recentre", "Walk", "Send", "Teleport"]
    } else {
        &["recentre", "Walk", "Send"]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalktoCaption {
    None,
    Walk { requested: Tile, target: Tile },
    TeleportOnly { requested: Tile },
    Blocked { requested: Tile },
}

pub(crate) fn walkto_selection_caption(
    pending: Option<WalkSelection>,
    teleport: bool,
) -> WalktoCaption {
    match pending {
        None => WalktoCaption::None,
        Some(selection) => match selection.walk_target() {
            Some(target) => WalktoCaption::Walk {
                requested: selection.requested(),
                target,
            },
            None if teleport => WalktoCaption::TeleportOnly {
                requested: selection.requested(),
            },
            None => WalktoCaption::Blocked {
                requested: selection.requested(),
            },
        },
    }
}

pub(crate) fn ellipsize_to_width(ui: &Ui, text: &str, max_w: f32) -> String {
    let mut out = String::new();
    ellipsize_into(ui, text, max_w, &mut out);
    out
}

/// Append `text` to `out`, cut to `max_w` with a trailing "…" when too wide (nothing when even
/// "…" does not fit). The caller's buffer is reused across frames.
pub(crate) fn ellipsize_into(ui: &Ui, text: &str, max_w: f32, out: &mut String) {
    if max_w <= 0.0 {
        return;
    }
    if ui.calc_text_size(text)[0] <= max_w {
        out.push_str(text);
        return;
    }
    const ELLIPSIS: &str = "…";
    let ellipsis_w = ui.calc_text_size(ELLIPSIS)[0];
    if ellipsis_w >= max_w {
        return;
    }
    let mut lo = 0usize;
    let mut hi = text.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let Some(prefix) = text.get(..mid).filter(|p| p.is_char_boundary(p.len())) else {
            hi = mid.saturating_sub(1);
            continue;
        };
        let width = ui.calc_text_size(prefix)[0];
        if width + ellipsis_w <= max_w {
            lo = mid;
        } else {
            hi = mid.saturating_sub(1);
        }
    }
    let mut end = lo.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&text[..end]);
    out.push_str(ELLIPSIS);
}

pub(crate) fn format_walkto_status(caption: WalktoCaption, status: &str) -> String {
    match caption {
        WalktoCaption::None => format!("click a tile, then Walk · {status}"),
        WalktoCaption::Walk { requested, target } => format!(
            "selected {} {} {} (walk target {} {}) · {status}",
            requested.x, requested.z, requested.level, target.x, target.z
        ),
        WalktoCaption::TeleportOnly { requested } => format!(
            "blocked {} {} {} (teleport only) · {status}",
            requested.x, requested.z, requested.level
        ),
        WalktoCaption::Blocked { requested } => format!(
            "blocked {} {} {} · {status}",
            requested.x, requested.z, requested.level
        ),
    }
}

/// Walk needs a snapped target. Teleport needs any selection when authorized.
pub(crate) fn walkto_actions_enabled(
    pending: Option<WalkSelection>,
    teleport: bool,
) -> (bool, bool) {
    (
        pending.is_some_and(|selection| selection.walk_target().is_some()),
        teleport && pending.is_some(),
    )
}

/// Space left on the current widget row after the last item (screen space).
pub(crate) fn remaining_on_row(ui: &Ui) -> f32 {
    let spacing = ui.clone_style().item_spacing()[0];
    let right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
    (right - ui.item_rect_max()[0] - spacing).max(0.0)
}

/// Keep the next toolbar widget on this row when `next_w` still fits.
pub(crate) fn toolbar_continue(ui: &Ui, next_w: f32) {
    if remaining_on_row(ui) >= next_w {
        ui.same_line();
    }
}

/// ImGui checkbox width: square + inner gap + label.
pub(crate) fn checkbox_w(ui: &Ui, label: &str) -> f32 {
    let inner = ui.clone_style().item_inner_spacing()[0];
    let text = ui.calc_text_size(label)[0];
    ui.frame_height() + inner + text
}

/// Footer is one status/action row plus the gap under the canvas child.
pub(crate) fn map_footer_reserve(ui: &Ui) -> f32 {
    ui.frame_height() + ui.clone_style().item_spacing()[1]
}

/// The width a text-only button of `label` occupies under the current style,
/// for right-aligning a button against the content region edge.
pub(crate) fn button_w(ui: &Ui, label: &str) -> f32 {
    let text = ui.calc_text_size(label)[0];
    text + 2.0 * ui.clone_style().frame_padding()[0]
}
