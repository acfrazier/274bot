/// A chrome inventory entry: one left-nav section, whether it is wired to a
/// live handler, and which campaign is expected to implement it.
pub struct Section {
    pub id: &'static str,
    pub wired: bool,
    pub campaign_hint: Option<&'static str>,
}

/// Static inventory of rs2b0t chrome sections.
pub fn sections() -> &'static [Section] {
    &[
        Section {
            id: "profile",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "script",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "debug",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "parameters",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "status",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "log",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "rendering",
            wired: true,
            campaign_hint: None,
        },
        Section {
            id: "input",
            wired: true,
            campaign_hint: None,
        },
    ]
}

/// Gap between equal-width buttons (rs2b0t `gap: 6px`).
pub const BUTTON_GAP: f32 = 6.0;
/// Below this, a row of equal buttons stacks full-width instead of overflowing.
pub const MIN_BUTTON: f32 = 72.0;

/// Width of each of `count` equal buttons in an `avail` strip, with gaps.
/// The row never exceeds `avail` (the 330px panel must not grow a horizontal
/// scrollbar).
pub fn equal_button_width(avail: f32, count: usize) -> f32 {
    let n = count.max(1) as f32;
    let avail = avail.max(1.0);
    ((avail - BUTTON_GAP * (n - 1.0)) / n).max(1.0)
}

/// `(button_width, stack)`: stack full-width when equal cells would be too
/// narrow for the label to exist without forcing a horizontal scroll.
pub fn button_row_layout(avail: f32, count: usize) -> (f32, bool) {
    button_row_layout_min(avail, count, MIN_BUTTON)
}

/// Like [`button_row_layout`], with an explicit minimum cell width.
pub fn button_row_layout_min(avail: f32, count: usize, min: f32) -> (f32, bool) {
    let w = equal_button_width(avail, count);
    if w < min {
        (avail.max(1.0), true)
    } else {
        (w, false)
    }
}

/// Wrapping equal-width cells: `(width, same_line)`. A leftover last row
/// (one button) takes the full `avail`, matching WalkTo under Log in/Log out.
pub fn button_cells(avail: f32, count: usize) -> Vec<(f32, bool)> {
    button_cells_min(avail, count, MIN_BUTTON)
}

/// Like [`button_cells`], wrapping when a cell would be narrower than `min`.
pub fn button_cells_min(avail: f32, count: usize, min: f32) -> Vec<(f32, bool)> {
    let count = count.max(1);
    let avail = avail.max(1.0);
    let min = min.max(1.0);
    let mut per_row = 1usize;
    for n in 1..=count {
        if equal_button_width(avail, n) + 0.01 >= min {
            per_row = n;
        }
    }
    (0..count)
        .map(|i| {
            let row = i / per_row;
            let last_row = (count - 1) / per_row;
            let n_this = if row == last_row {
                count - row * per_row
            } else {
                per_row
            };
            (equal_button_width(avail, n_this), i % per_row != 0)
        })
        .collect()
}

/// Longest General-config label needs more than [`MIN_BUTTON`] or the
/// 330px 3-up row clips "General config".
pub const CONFIG_MIN: f32 = 124.0;

/// Title-row tooltips for the wired MultiBox toggle: `on` = the sidecar
/// rail/grid is up, `off` = closing it does not log anyone out.
pub fn multibox_tooltip(on: bool) -> &'static str {
    if on {
        "hide rail — slots keep running"
    } else {
        "sidecar wall"
    }
}

/// Default strip heading order. Drag a collapsing header to reorder;
/// unknown/missing ids are filled from this list. "fleet" draws only while
/// the rail is hidden (Grid, or MultiBox off).
pub const HEADING_ORDER: &[&str] = &[
    "status", "fleet", "resource", "profile", "script", "debug", "log",
];

/// Merge a saved order with [`HEADING_ORDER`]: drop unknown ids, append
/// any missing defaults (so old prefs still show new headings).
pub fn resolve_heading_order(saved: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in saved {
        if HEADING_ORDER.contains(&id.as_str()) && !out.iter().any(|x| x == id) {
            out.push(id.clone());
        }
    }
    for id in HEADING_ORDER {
        if !out.iter().any(|x| x == *id) {
            out.push((*id).to_string());
        }
    }
    out
}

/// Move `from` in front of `onto`. No-op if either id is missing.
pub fn move_heading(order: &mut Vec<String>, from: &str, onto: &str) {
    if from == onto {
        return;
    }
    let Some(i) = order.iter().position(|x| x == from) else {
        return;
    };
    order.remove(i);
    let at = order.iter().position(|x| x == onto).unwrap_or(order.len());
    order.insert(at, from.to_string());
}

/// Under WalkTo, above the reorderable headings: General config, Nav
/// config, Loadouts, and Script prefs are live windows.
pub const MOCK_BUTTONS: &[&str] = &[];

pub const SCRIPT_ROW: &[&str] = &["Start", "Pause", "Stop"];
/// First config row under WalkTo.
pub const CONFIG_HOST_ROW: &[&str] = &["General config", "Nav config", "Servers"];
/// Second config row: loadouts + script parameter editors.
pub const CONFIG_SCRIPT_ROW: &[&str] = &["Loadouts", "Script prefs"];
/// Legacy 3-up row (superseded by the two rows above).
pub const CONFIG_ROW: &[&str] = &["General config", "Nav config", "Loadouts"];
