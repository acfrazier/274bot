//! Pane rectangles for one terminal size. Pure arithmetic over the area and
//! a [`LayoutSpec`]: no app state and no drawing.
//!
//! Full layout (Standard and Large): Fleet left, View centre, Inspector
//! right, the log drawer under them and one keybar row. The simple layout
//! drops the View pane and the minimap: Fleet left, the active tab right.
//! Compact (80x24 is the floor) shows one main pane; the Fleet drawer is a
//! 42-column column on the left of it and the main pane takes the rest, so
//! nothing it draws is ever hidden under a click target.

use ratatui::layout::Rect;

use super::{Screen, SizeClass};

/// Columns of the Compact Fleet drawer.
pub const FLEET_DRAWER_W: u16 = 42;
/// Columns of the Standard Inspector.
const STANDARD_INSPECTOR_W: u16 = 36;
/// From this width Standard shows the Inspector without being asked.
const STANDARD_INSPECTOR_FROM: u16 = 120;
/// Rows of the Large minimap.
pub const MINIMAP_H: u16 = 16;
/// Rows the Inspector tab keeps under the minimap; with less the minimap
/// is left out.
const MIN_TAB_ROWS: u16 = 10;
/// Narrowest View pane an Inspector may leave.
const MIN_VIEW_W: u16 = 30;
/// Narrowest View pane a peeked Inspector may leave.
const MIN_PEEK_VIEW_W: u16 = 12;

/// The pane that fills the whole body while zoomed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    Fleet,
    View,
    Inspector,
}

/// What the geometry depends on besides the terminal size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutSpec {
    pub screen: Screen,
    /// The simple (headless) layout: no View pane, no minimap.
    pub simple: bool,
    /// `[`: the Fleet column is hidden.
    pub fleet_hidden: bool,
    /// `]`: `Some(shown)` once the operator chose; `None` is the size's
    /// default (Large and 120 columns and up show it).
    pub inspector: Option<bool>,
    /// A hidden Inspector opened for one F-key and closed with the focus.
    pub peek: bool,
    /// `M`: the Large minimap.
    pub minimap: bool,
    pub zoom: Option<Zoom>,
    /// Compact: the Fleet drawer is open.
    pub fleet_drawer: bool,
    /// Compact: the main pane is the View pane, not the Inspector tab.
    pub main_view: bool,
}

impl Default for LayoutSpec {
    fn default() -> Self {
        Self {
            screen: Screen::Bot,
            simple: false,
            fleet_hidden: false,
            inspector: None,
            peek: false,
            minimap: true,
            zoom: None,
            fleet_drawer: false,
            main_view: false,
        }
    }
}

/// The pane rectangles for one frame. Empty rects are hidden panes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellRects {
    /// Two header rows: title, counts, resources; then the tab bar.
    pub header: Rect,
    pub fleet: Rect,
    /// The View pane (full layout only).
    pub view: Rect,
    /// The Inspector tab.
    pub detail: Rect,
    /// Large: the minimap above the Inspector tab.
    pub minimap: Rect,
    /// Message line plus log rows (Compact: three plain rows).
    pub drawer: Rect,
    /// One row: keyboard scope and its keys.
    pub footer: Rect,
}

/// The panes of the body.
#[derive(Debug, Clone, Copy, Default)]
struct Panes {
    fleet: Rect,
    view: Rect,
    detail: Rect,
}

/// Lay the shell out for `area`. The drawer shrinks to its message line
/// while the Log tab already shows the log.
pub fn shell_rects(area: Rect, class: SizeClass, spec: &LayoutSpec) -> ShellRects {
    let header_h = area.height.min(2);
    let footer_h = u16::from(area.height > header_h);
    let free = area.height.saturating_sub(header_h + footer_h);
    let drawer_h = drawer_rows(class, spec.screen).min(free / 2);
    let body_h = free - drawer_h;
    let body = Rect::new(area.x, area.y + header_h, area.width, body_h);
    let drawer = Rect::new(area.x, body.y + body_h, area.width, drawer_h);
    let panes = match class {
        SizeClass::Compact => compact_panes(body, spec),
        _ => column_panes(body, class, spec),
    };
    let (minimap, detail) = carve_minimap(class, spec, panes.detail);
    ShellRects {
        header: Rect::new(area.x, area.y, area.width, header_h),
        fleet: panes.fleet,
        view: panes.view,
        detail,
        minimap,
        drawer,
        footer: Rect::new(area.x, drawer.y + drawer_h, area.width, footer_h),
    }
}

fn drawer_rows(class: SizeClass, screen: Screen) -> u16 {
    if screen == Screen::Logs {
        return 1;
    }
    match class {
        SizeClass::Compact => 3,
        SizeClass::Standard => 7,
        SizeClass::Large => 10,
    }
}

/// One main pane; the drawer, when open, is a column left of it, and a
/// zoomed Fleet is the whole body.
fn compact_panes(body: Rect, spec: &LayoutSpec) -> Panes {
    if spec.zoom == Some(Zoom::Fleet) {
        return Panes {
            fleet: body,
            ..Panes::default()
        };
    }
    let drawer_w = if spec.fleet_drawer {
        FLEET_DRAWER_W.min(body.width)
    } else {
        0
    };
    let fleet = Rect::new(body.x, body.y, drawer_w, body.height);
    let main = Rect::new(
        body.x + drawer_w,
        body.y,
        body.width - drawer_w,
        body.height,
    );
    if spec.main_view && !spec.simple {
        Panes {
            fleet,
            view: main,
            detail: Rect::default(),
        }
    } else {
        Panes {
            fleet,
            view: Rect::default(),
            detail: main,
        }
    }
}

/// Fleet column width: Standard 28 % clamped to 30-36, Large 24 % clamped
/// to 40-48.
pub fn fleet_width(class: SizeClass, width: u16) -> u16 {
    let (percent, low, high) = if class == SizeClass::Large {
        (24, 40, 48)
    } else {
        (28, 30, 36)
    };
    percent_of(width, percent).clamp(low, high).min(width)
}

/// `percent` of `width`, rounded to the nearest column.
fn percent_of(width: u16, percent: u32) -> u16 {
    ((u32::from(width) * percent + 50) / 100).min(u32::from(u16::MAX)) as u16
}

/// Inspector column width: Large 23 % clamped to 40-46, Standard 36.
pub fn inspector_width(class: SizeClass, width: u16) -> u16 {
    if class == SizeClass::Large {
        percent_of(width, 23).clamp(40, 46)
    } else {
        STANDARD_INSPECTOR_W
    }
}

/// Whether the Inspector shows without being asked: Large, and Standard
/// from 120 columns.
pub fn inspector_default(class: SizeClass, width: u16) -> bool {
    class == SizeClass::Large || width >= STANDARD_INSPECTOR_FROM
}

fn zoomed_panes(body: Rect, zoom: Zoom, spec: &LayoutSpec) -> Panes {
    match zoom {
        Zoom::Fleet => Panes {
            fleet: body,
            ..Panes::default()
        },
        Zoom::View if !spec.simple => Panes {
            view: body,
            ..Panes::default()
        },
        Zoom::View | Zoom::Inspector => Panes {
            detail: body,
            ..Panes::default()
        },
    }
}

fn column_panes(body: Rect, class: SizeClass, spec: &LayoutSpec) -> Panes {
    if let Some(zoom) = spec.zoom {
        return zoomed_panes(body, zoom, spec);
    }
    let fleet_w = if spec.fleet_hidden {
        0
    } else {
        fleet_width(class, body.width)
    };
    let fleet = Rect::new(body.x, body.y, fleet_w, body.height);
    let rest = Rect::new(body.x + fleet_w, body.y, body.width - fleet_w, body.height);
    if spec.simple {
        return Panes {
            fleet,
            view: Rect::default(),
            detail: rest,
        };
    }
    let insp_w = inspector_width(class, body.width);
    let room = if spec.peek {
        MIN_PEEK_VIEW_W
    } else {
        MIN_VIEW_W
    };
    let shown = (spec
        .inspector
        .unwrap_or(inspector_default(class, body.width))
        || spec.peek)
        && rest.width >= insp_w + room;
    let detail_w = if shown { insp_w } else { 0 };
    Panes {
        fleet,
        view: Rect::new(rest.x, rest.y, rest.width - detail_w, rest.height),
        detail: Rect::new(
            rest.x + rest.width - detail_w,
            rest.y,
            detail_w,
            rest.height,
        ),
    }
}

/// Large: the minimap takes the top of the Inspector column while the tab
/// below keeps enough rows.
fn carve_minimap(class: SizeClass, spec: &LayoutSpec, detail: Rect) -> (Rect, Rect) {
    let wanted = class == SizeClass::Large
        && spec.minimap
        && !spec.simple
        && spec.zoom.is_none()
        && detail.height >= MINIMAP_H + MIN_TAB_ROWS;
    if !wanted {
        return (Rect::default(), detail);
    }
    let minimap = Rect::new(detail.x, detail.y, detail.width, MINIMAP_H);
    let rest = Rect::new(
        detail.x,
        detail.y + MINIMAP_H,
        detail.width,
        detail.height - MINIMAP_H,
    );
    (minimap, rest)
}
