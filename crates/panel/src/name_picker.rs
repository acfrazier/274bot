//! Shared name-hit picker rows for the Loadouts search and the Debug name picker.
//!
//! Both popups list selected-content name hits (Loadouts [`ItemSearchHit`] rows
//! and Debug [`DebugName`] rows). One row implementation keeps them consistent:
//! the full display name is the primary text, `#id alias` is dimmed secondary
//! text pinned to the right, and the name column is sized from the longest
//! visible name — so a tight popup clips or scrolls the alias first and never
//! truncates the name before it. The picked row stays obvious: exactly one row
//! carries the `selected` highlight (the row matching the current field value,
//! else the first row).

use api::debug_commands::DebugName;
use api::game_data::ItemSearchHit;
use dear_imgui_rs::{ListClipper, Ui};

/// Narrowest the picker popup may shrink to, in logical px. The old Debug
/// popup bottomed out at 180, which is what truncated every name column.
pub const PICKER_MIN_WIDTH: f32 = 360.0;
/// Widest the popup may grow to from content alone, in logical px. Wider than
/// this the rows scroll instead of pushing the popup out of the panel.
pub const PICKER_MAX_WIDTH: f32 = 560.0;
/// Fixed list height for the hit rows, in logical px.
pub const PICKER_LIST_HEIGHT: f32 = 200.0;
/// Gap between the name column and the right-aligned secondary text.
const NAME_GAP: f32 = 12.0;
/// Popup chrome allowance (frame padding plus the list scrollbar) subtracted
/// before comparing content against the popup width.
const ROW_PAD: f32 = 28.0;

/// One selected-content name hit, regardless of which search produced it.
pub trait NameHitRow {
    /// Full display name: primary text, never truncated before the alias.
    fn hit_name(&self) -> &str;
    /// Secondary identity text (`#id alias`): dimmed, pinned right.
    fn hit_secondary(&self) -> String;
    /// Current field value this row would write back when picked.
    fn hit_value(&self) -> &str;
}

/// `#id` plus the alias when there is one — the dimmed secondary identity.
fn secondary_label(id: i32, alias: &str) -> String {
    if alias.is_empty() {
        format!("#{}", id)
    } else {
        format!("#{}  {}", id, alias)
    }
}

impl NameHitRow for DebugName {
    fn hit_name(&self) -> &str {
        &self.name
    }

    fn hit_secondary(&self) -> String {
        secondary_label(self.id, &self.alias)
    }

    fn hit_value(&self) -> &str {
        &self.alias
    }
}

impl NameHitRow for ItemSearchHit {
    fn hit_name(&self) -> &str {
        &self.name
    }

    fn hit_secondary(&self) -> String {
        secondary_label(self.id, &self.alias)
    }

    fn hit_value(&self) -> &str {
        &self.name
    }
}

/// Width of `text` in physical px under the current font, for column math.
fn text_width(ui: &Ui, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    ui.calc_text_size(text)[0]
}

#[derive(Debug, Clone, Default)]
struct FormattedRow {
    secondary: String,
    secondary_width: f32,
}

/// Formatted picker strings and font measurements for one immutable result set.
///
/// Keep one cache with each picker and call [`invalidate`](Self::invalidate)
/// whenever its query or source data changes.
#[derive(Debug, Clone, Default)]
pub struct PickerRows {
    rows: Vec<FormattedRow>,
    max_name_width: f32,
    max_secondary_width: f32,
    metric_key: Option<(f32, f32)>,
    content_width_key: Option<(f32, f32, f32)>,
    content_width: f32,
    dirty: bool,
}

impl PickerRows {
    /// Discard query/result-specific formatting while retaining vector capacity.
    pub fn invalidate(&mut self) {
        self.dirty = true;
        self.content_width_key = None;
    }

    /// Make sure this result set has formatted rows and metrics for the current
    /// font. Callers invalidate when the query or source data changes.
    pub(crate) fn ensure(&mut self, ui: &Ui, hits: &[impl NameHitRow]) {
        if self.dirty || self.rows.len() != hits.len() {
            self.rows.truncate(hits.len());
            self.rows
                .reserve(hits.len().saturating_sub(self.rows.len()));
            for (index, hit) in hits.iter().enumerate() {
                if index == self.rows.len() {
                    self.rows.push(FormattedRow::default());
                }
                self.rows[index].secondary = hit.hit_secondary();
            }
            self.dirty = false;
            self.content_width_key = None;
            self.measure(ui, hits);
            return;
        }

        let key = (crate::theme::ui_scale(ui), ui.current_font_size());
        if self.metric_key != Some(key) {
            self.content_width_key = None;
            self.measure(ui, hits);
        }
    }

    fn measure(&mut self, ui: &Ui, hits: &[impl NameHitRow]) {
        self.max_name_width = 0.0;
        self.max_secondary_width = 0.0;
        for (row, hit) in self.rows.iter_mut().zip(hits) {
            self.max_name_width = self.max_name_width.max(text_width(ui, hit.hit_name()));
            row.secondary_width = text_width(ui, &row.secondary);
            self.max_secondary_width = self.max_secondary_width.max(row.secondary_width);
        }
        self.metric_key = Some((crate::theme::ui_scale(ui), ui.current_font_size()));
    }

    /// Content-fit width is cached for this result set, font and parent width.
    pub(crate) fn content_width_for(&mut self, ui: &Ui, parent_width: f32) -> f32 {
        let key = (
            parent_width,
            crate::theme::ui_scale(ui),
            ui.current_font_size(),
        );
        if self.content_width_key != Some(key) {
            self.content_width = popup_width_for(
                ui,
                parent_width,
                self.max_name_width,
                self.max_secondary_width,
            );
            self.content_width_key = Some(key);
        }
        self.content_width
    }

    fn row(&self, index: usize) -> &FormattedRow {
        &self.rows[index]
    }
}

/// Screen-space work area of the current parent window, excluding its chrome.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PopupWorkArea {
    pub(crate) min: [f32; 2],
    pub(crate) max: [f32; 2],
}

impl PopupWorkArea {
    pub(crate) fn current(ui: &Ui) -> Self {
        ui.with_bound_context(|| {
            use dear_imgui_rs::sys;

            // SAFETY: `with_bound_context` installs this `Ui`'s context in
            // `GImGui`, and the `Ui` is in its active frame.
            let window = unsafe { sys::igGetCurrentWindowRead() };
            if window.is_null() {
                return Self {
                    min: [0.0; 2],
                    max: [0.0; 2],
                };
            }
            // SAFETY: `window` was just returned as this context's current
            // window; copy its POD rectangles immediately without retaining it.
            let (work, clip) = unsafe { ((*window).WorkRect, (*window).InnerClipRect) };
            Self {
                min: [work.Min.x.max(clip.Min.x), work.Min.y.max(clip.Min.y)],
                max: [work.Max.x.min(clip.Max.x), work.Max.y.min(clip.Max.y)],
            }
        })
    }

    fn extent(self, axis: usize) -> Option<f32> {
        let extent = self.max[axis] - self.min[axis];
        (self.min[axis].is_finite()
            && self.max[axis].is_finite()
            && extent.is_finite()
            && extent > 0.0)
            .then_some(extent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PopupLayout {
    pub(crate) content_width: f32,
    pub(crate) list_height: f32,
    position: [f32; 2],
    desired_window_width: f32,
    constrained_height: f32,
}

/// Compute popup geometry for the parent's work area. The resulting geometry
/// is applied by `popup`, which immediately begins the popup.
pub(crate) fn prepare_popup(
    ui: &Ui,
    work_area: PopupWorkArea,
    anchor: [[f32; 2]; 2],
    hits: &[impl NameHitRow],
    rows: &mut PickerRows,
) -> PopupLayout {
    // SAFETY: the frame owns a live style here; copy its scalar geometry
    // immediately rather than retaining the reference.
    let (padding, border, spacing_y) = unsafe {
        let style = ui.style();
        (
            style.window_padding(),
            style.popup_border_size(),
            style.item_spacing()[1],
        )
    };
    let chrome = [2.0 * (padding[0] + border), 2.0 * (padding[1] + border)];
    let work_width = work_area.extent(0);
    let work_height = work_area.extent(1);
    let content_width = popup_content_width(ui, rows, hits, work_width, chrome[0]);
    let (fixed_content_height, list_height) =
        popup_list_height(ui, work_height, chrome[1], spacing_y);

    let max_window_width = work_width.unwrap_or(content_width + chrome[0]).max(1.0);
    let max_window_height = work_height
        .unwrap_or(fixed_content_height + list_height + chrome[1])
        .max(1.0);
    let desired_window_width = (content_width + chrome[0]).min(max_window_width);
    let desired_window_height =
        (fixed_content_height + list_height + chrome[1]).min(max_window_height);

    let [position_x, position_y] = popup_position(
        work_area,
        anchor,
        desired_window_width,
        desired_window_height,
    );
    let constrained_height = work_height.map_or(max_window_height, |height| {
        (work_area.max[1] - position_y).max(0.0).min(height)
    });

    PopupLayout {
        content_width,
        list_height,
        position: [position_x, position_y],
        desired_window_width,
        constrained_height,
    }
}

/// The popup's content width: measured rows clamped to the parent work
/// area, or the picker minimum without a usable parent width.
fn popup_content_width(
    ui: &Ui,
    rows: &mut PickerRows,
    hits: &[impl NameHitRow],
    work_width: Option<f32>,
    chrome_x: f32,
) -> f32 {
    let content_width_limit = work_width.map_or(0.0, |width| (width - chrome_x).max(0.0));
    rows.ensure(ui, hits);
    let requested_width = rows.content_width_for(ui, content_width_limit);
    if work_width.is_some() {
        requested_width.min(content_width_limit)
    } else {
        // Without a usable parent width, use the picker minimum, not its max.
        requested_width.min(crate::theme::scale_px(ui, PICKER_MIN_WIDTH))
    }
}

/// The list's fixed content height (two text lines, two frames, five gaps)
/// and the list height that fits the work area.
fn popup_list_height(
    ui: &Ui,
    work_height: Option<f32>,
    chrome_y: f32,
    spacing_y: f32,
) -> (f32, f32) {
    let fixed_content_height =
        2.0 * ui.text_line_height() + 2.0 * ui.frame_height() + 5.0 * spacing_y;
    let requested_list_height = crate::theme::scale_px(ui, PICKER_LIST_HEIGHT);
    let list_height = work_height.map_or(requested_list_height, |height| {
        requested_list_height.min((height - chrome_y - fixed_content_height).max(0.0))
    });
    (fixed_content_height, list_height)
}

/// Popup top-left position: the anchor clamped into the work area, with
/// the work-area min as the fallback for non-finite inputs.
fn popup_position(
    work_area: PopupWorkArea,
    anchor: [[f32; 2]; 2],
    desired_window_width: f32,
    desired_window_height: f32,
) -> [f32; 2] {
    let fallback_position = [
        if work_area.min[0].is_finite() {
            work_area.min[0]
        } else {
            0.0
        },
        if work_area.min[1].is_finite() {
            work_area.min[1]
        } else {
            0.0
        },
    ];
    let anchor_min_x = if anchor[0][0].is_finite() {
        anchor[0][0]
    } else {
        fallback_position[0]
    };
    let anchor_min_y = if anchor[0][1].is_finite() {
        anchor[0][1]
    } else {
        fallback_position[1]
    };
    let anchor_max_y = if anchor[1][1].is_finite() {
        anchor[1][1]
    } else {
        anchor_min_y
    };
    let position_x = popup_position_x(
        work_area,
        anchor_min_x,
        desired_window_width,
        fallback_position[0],
    );
    let position_y = popup_position_y(
        work_area,
        anchor_min_y,
        anchor_max_y,
        desired_window_height,
        fallback_position[1],
    );
    [position_x, position_y]
}

/// The popup's x position: the anchor clamped so the popup stays right of
/// the work area's left edge, or `fallback` when it is not finite.
fn popup_position_x(
    work_area: PopupWorkArea,
    anchor_min_x: f32,
    desired_window_width: f32,
    fallback: f32,
) -> f32 {
    let position_x = work_area.extent(0).map_or(anchor_min_x, |_| {
        let max_x = work_area.max[0] - desired_window_width;
        if max_x >= work_area.min[0] {
            anchor_min_x.clamp(work_area.min[0], max_x)
        } else {
            work_area.min[0]
        }
    });
    if position_x.is_finite() {
        position_x
    } else {
        fallback
    }
}

/// The popup's y position: below the anchor when it fits, else above, else
/// the work area's top edge; `fallback` when it is not finite.
fn popup_position_y(
    work_area: PopupWorkArea,
    anchor_min_y: f32,
    anchor_max_y: f32,
    desired_window_height: f32,
    fallback: f32,
) -> f32 {
    let position_y = work_area.extent(1).map_or(anchor_max_y, |_| {
        let below = anchor_max_y;
        let above = anchor_min_y - desired_window_height;
        if below + desired_window_height <= work_area.max[1] {
            below.max(work_area.min[1])
        } else if above >= work_area.min[1] {
            above
        } else {
            work_area.min[1]
        }
    });
    if position_y.is_finite() {
        position_y
    } else {
        fallback
    }
}

/// Apply prepared geometry and begin the popup as one operation so its
/// next-window data cannot leak to a later window.
pub(crate) fn popup<State>(
    ui: &Ui,
    id: &str,
    state: &mut State,
    prepare: impl FnOnce(&mut State) -> PopupLayout,
    draw: impl FnOnce(&mut State, PopupLayout),
) -> PopupLayout {
    let layout = prepare(state);
    use dear_imgui_rs::sys;
    // SAFETY: `with_bound_context` installs this `Ui`'s context in `GImGui`.
    // The position is finite and the computed constraints are finite and
    // non-negative. `ui.popup` immediately follows and calls BeginPopup on
    // this same `Ui`, consuming this context's next-window data on every path.
    ui.with_bound_context(|| unsafe {
        sys::igSetNextWindowPos(
            sys::ImVec2_c {
                x: layout.position[0],
                y: layout.position[1],
            },
            sys::ImGuiCond_Always,
            sys::ImVec2_c { x: 0.0, y: 0.0 },
        );
        sys::igSetNextWindowSizeConstraints(
            sys::ImVec2_c { x: 0.0, y: 0.0 },
            sys::ImVec2_c {
                x: layout.desired_window_width,
                y: layout.constrained_height,
            },
            None,
            std::ptr::null_mut(),
        );
    });
    ui.popup(id, || draw(state, layout));
    layout
}

/// Index of the row to highlight: the row matching the field's current value,
/// else the first row so the highlight always marks something.
pub fn selected_row(hits: &[impl NameHitRow], current_value: &str) -> Option<usize> {
    if hits.is_empty() {
        return None;
    }
    Some(
        hits.iter()
            .position(|hit| hit.hit_value() == current_value)
            .unwrap_or(0),
    )
}

/// Popup content width from measured rows, clamped to the available parent
/// work area after popup padding and border are removed.
///
/// Font measurements and the min/max/pad/gap constants use scaled physical px.
pub fn popup_width_for(ui: &Ui, parent_avail: f32, max_name_w: f32, max_secondary_w: f32) -> f32 {
    use crate::theme::scale_px;
    popup_width_in(
        parent_avail,
        max_name_w,
        max_secondary_w,
        PopupWidthBounds {
            min_w: scale_px(ui, PICKER_MIN_WIDTH),
            max_w: scale_px(ui, PICKER_MAX_WIDTH),
            pad: scale_px(ui, ROW_PAD),
            gap: scale_px(ui, NAME_GAP),
        },
    )
}

/// The scaled bounds and metrics [`popup_width_in`] clamps against.
pub struct PopupWidthBounds {
    /// Scaled minimum popup width.
    pub min_w: f32,
    /// Scaled maximum popup width.
    pub max_w: f32,
    /// Scaled row padding.
    pub pad: f32,
    /// Scaled gap between the name and secondary columns.
    pub gap: f32,
}

/// Core width calculation with explicit bounds, usable without an ImGui context.
pub fn popup_width_in(
    parent_avail: f32,
    max_name_w: f32,
    max_secondary_w: f32,
    bounds: PopupWidthBounds,
) -> f32 {
    let fallback = bounds.min_w.min(bounds.max_w);
    let parent = if parent_avail.is_finite() && parent_avail > 0.0 {
        parent_avail
    } else {
        fallback
    };
    (bounds.pad + max_name_w + bounds.gap + max_secondary_w)
        .clamp(bounds.min_w, bounds.max_w)
        .min(parent)
}
/// The selectable spans the full row (`content_w`, at least the child's
/// available width) so its click target and highlight cover the whole row.
/// Cached strings and measurements are rebuilt only for a changed result set.
pub fn draw_hit_rows(
    ui: &Ui,
    hits: &[impl NameHitRow],
    rows: &mut PickerRows,
    selected: Option<usize>,
) -> Option<usize> {
    rows.ensure(ui, hits);
    if hits.is_empty() {
        return None;
    }
    let avail = ui.content_region_avail()[0].max(1.0);
    let gap = crate::theme::scale_px(ui, NAME_GAP);
    let content_w = (rows.max_name_width + gap + rows.max_secondary_width).max(avail);
    let highlight = selected.unwrap_or(0).min(hits.len() - 1);

    let mut picked = None;
    for index in ListClipper::new(hits.len()).begin(ui).iter() {
        if draw_hit_row(
            ui,
            &hits[index],
            rows.row(index),
            index,
            highlight,
            content_w,
        ) {
            picked = Some(index);
        }
    }
    picked
}

/// One hit row: the full-width selectable, its hover tooltip and the
/// right-pinned secondary label. Returns whether the selectable was picked.
fn draw_hit_row(
    ui: &Ui,
    hit: &impl NameHitRow,
    cached: &FormattedRow,
    index: usize,
    highlight: usize,
    content_w: f32,
) -> bool {
    let _id = ui.push_id(index);
    let row_x = ui.cursor_pos_x();
    let mut picked = false;
    if ui
        .selectable_config(hit.hit_name())
        .selected(index == highlight)
        .size([content_w, 0.0])
        .build()
    {
        picked = true;
    }
    if ui.is_item_hovered() {
        ui.tooltip(|| {
            ui.text(hit.hit_name());
            ui.same_line();
            ui.text(&cached.secondary);
        });
    }
    ui.same_line();
    ui.set_cursor_pos_x((row_x + content_w - cached.secondary_width).max(row_x));
    ui.text_disabled(&cached.secondary);
    picked
}
