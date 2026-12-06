//! The reused paint layout: every rectangle a renderer draws, in
//! applet pixels, from a [`PaintView`] and one measured cell width.
//!
//! A [`PaintLayout`] is reused every frame. Its vectors keep their
//! capacity, so a steady frame allocates nothing. They grow once to
//! the largest paint seen. The script crate caps the lines and the
//! buttons a frame can advertise.

use super::super::paint::{ChromeBandView, PaintButtonView, PaintView};
use super::super::paint_style::{
    BUTTON_GAP, BUTTON_H, BUTTON_PAD, BUTTON_ROW_ADVANCE, BUTTON_TOP_GAP, FOOTER_H, LINE, PAD,
    PANEL_RECT, RAIL_INSET, RAIL_TEXT_DX, RAIL_TEXT_TOP_FRAC, RAIL_W, STRIP_TAB_INSET, TAB_GAP,
    TAB_H, TAB_INSET, TAB_PAD, TAB_TEXT_DX, TAB_TEXT_DY, TAB_TRAIL, TAB_X0, TEXT_DY, TITLE_H,
    TITLE_TEXT_DY, TOGGLE_W,
};
use super::items::{ButtonItem, ButtonPlan, ChromeItem, FooterLayout, PaintSlot, RowItem, TabItem};
use super::rect::{cells_in, PaintRect};
use super::text::text_cells;

/// A reused paint layout. See the module text.
#[derive(Debug, Default)]
pub struct PaintLayout {
    panel: PaintRect,
    title_bar: PaintRect,
    toggle: PaintRect,
    title_cells: usize,
    strip_tabs: Vec<ChromeItem>,
    strip_status: Option<PaintSlot>,
    strip_brand: Option<PaintSlot>,
    tabs: Vec<TabItem>,
    rail_rect: Option<PaintRect>,
    rail: Vec<ChromeItem>,
    rows: Vec<RowItem>,
    buttons: Vec<ButtonItem>,
    footer: Option<FooterLayout>,
    button_plans: Vec<ButtonPlan>,
}

/// Lay the kept buttons out from (`left`, 0), wrapping at `right`.
/// The y of each rect is its row's offset from the flow top. Returns
/// the row count.
fn flow_buttons(
    plans: &[ButtonPlan],
    out: &mut Vec<ButtonItem>,
    left: f32,
    right: f32,
    cell_w: f32,
) -> usize {
    out.clear();
    let body_w = (right - left).max(1.0);
    let mut x = left;
    let mut row = 0usize;
    for plan in plans {
        if !plan.keep {
            continue;
        }
        let w = plan.width.min(body_w);
        if x > left && x + w > right {
            row += 1;
            x = left;
        }
        out.push(ButtonItem {
            index: plan.index,
            rect: PaintRect::new(x, row as f32 * BUTTON_ROW_ADVANCE, w, BUTTON_H),
            label_cells: cells_in(w - BUTTON_PAD, cell_w),
        });
        x += w + BUTTON_GAP;
    }
    if out.is_empty() {
        0
    } else {
        row + 1
    }
}

impl PaintLayout {
    /// An empty layout. [`compute`](Self::compute) fills it.
    pub fn new() -> Self {
        Self::default()
    }

    /// The panel rectangle. Its height is the title bar's while the
    /// layout is collapsed.
    pub fn panel(&self) -> PaintRect {
        self.panel
    }

    /// The region under the title bar at the panel's full height.
    pub fn body(&self) -> PaintRect {
        PaintRect::new(
            PANEL_RECT[0],
            PANEL_RECT[1] + TITLE_H,
            PANEL_RECT[2],
            PANEL_RECT[3] - TITLE_H,
        )
    }

    /// The title bar rectangle.
    pub fn title_bar(&self) -> PaintRect {
        self.title_bar
    }

    /// The collapse toggle square, and its click target. A click
    /// anywhere else on the title bar does not collapse the paint.
    pub fn toggle(&self) -> PaintRect {
        self.toggle
    }

    /// The cells the title text may use before the toggle.
    pub fn title_cells(&self) -> usize {
        self.title_cells
    }

    /// The strip's tabs, left to right.
    pub fn strip_tabs(&self) -> &[ChromeItem] {
        &self.strip_tabs
    }

    /// The strip's status slot. It starts at the first free slot after
    /// the strip tabs. Its cells stop one cell short of the brand.
    pub fn strip_status(&self) -> Option<PaintSlot> {
        self.strip_status
    }

    /// The strip's brand slot.
    pub fn strip_brand(&self) -> Option<PaintSlot> {
        self.strip_brand
    }

    /// The tabs-band entries, band by band, left to right.
    pub fn tabs(&self) -> &[TabItem] {
        &self.tabs
    }

    /// The rail's whole area. Its height is the body less one line.
    pub fn rail_rect(&self) -> Option<PaintRect> {
        self.rail_rect
    }

    /// The rail's entries, top to bottom.
    pub fn rail(&self) -> &[ChromeItem] {
        &self.rail
    }

    /// The visible text rows, top to bottom. Rows that would pass
    /// under the button flow are absent.
    pub fn rows(&self) -> &[RowItem] {
        &self.rows
    }

    /// The drawn buttons, in advertised order.
    pub fn buttons(&self) -> &[ButtonItem] {
        &self.buttons
    }

    /// The footer's place.
    pub fn footer(&self) -> Option<FooterLayout> {
        self.footer
    }

    /// Fill the layout for `view`. `collapsed` keeps only the title
    /// bar. `cell_w` is the renderer's measured cell width in applet
    /// pixels. A non-positive or non-finite `cell_w` counts as 1.
    pub fn compute(&mut self, view: PaintView<'_>, collapsed: bool, cell_w: f32) {
        let cell = if cell_w.is_finite() && cell_w > 0.0 {
            cell_w
        } else {
            1.0
        };
        let [px, py, pw, ph] = PANEL_RECT;
        self.panel = PaintRect::new(px, py, pw, if collapsed { TITLE_H } else { ph });
        self.title_bar = PaintRect::new(px, py, pw, TITLE_H);
        self.toggle = PaintRect::new(px + pw - TOGGLE_W, py, TOGGLE_W, TITLE_H);
        self.title_cells = cells_in(self.toggle.x - (px + PAD), cell);
        self.reset();
        if let Some(strip) = view.strip() {
            self.compute_strip(strip, view.title(), cell, px, py, pw);
        }
        if collapsed {
            return;
        }
        let mut content_top = py + TITLE_H;
        for (band_index, band) in view.tabs().enumerate() {
            content_top = self.compute_band(band, band_index, cell, px, pw, content_top);
        }
        let panel_bottom = py + ph;
        let footer_h = if view.footer().is_some() {
            FOOTER_H
        } else {
            0.0
        };
        let content_bottom = panel_bottom - footer_h;
        let rail = view.rail().filter(|band| !band.names().is_empty());
        let (body_left, body_right, body_w) =
            self.compute_rail(rail, content_top, panel_bottom, cell, px, pw);
        let button_rows = self.compute_buttons(
            view.buttons(),
            body_left,
            body_right,
            content_top,
            content_bottom,
            cell,
        );
        let visible =
            self.place_button_flow(view.lines(), button_rows, content_top, content_bottom, py);
        self.push_rows(body_left, body_w, content_top, visible, cell);
        if let Some(footer) = view.footer() {
            self.compute_footer(footer, cell, px, pw, panel_bottom);
        }
    }

    /// Clear every laid-out entry; the frame's rectangles and the title
    /// cells stay as this frame's prologue set them.
    fn reset(&mut self) {
        self.strip_tabs.clear();
        self.strip_status = None;
        self.strip_brand = None;
        self.tabs.clear();
        self.rail_rect = None;
        self.rail.clear();
        self.rows.clear();
        self.buttons.clear();
        self.footer = None;
        self.button_plans.clear();
    }

    /// The strip: its tabs, then the status and brand slots the tabs
    /// leave room for.
    fn compute_strip(
        &mut self,
        strip: ChromeBandView<'_>,
        title: Option<&str>,
        cell: f32,
        px: f32,
        py: f32,
        pw: f32,
    ) {
        let brand = strip.brand().or(title).unwrap_or("");
        let brand_chars = brand.chars().count();
        let brand_reserve = if brand_chars == 0 {
            TOGGLE_W
        } else {
            brand_chars as f32 * cell + PAD + TOGGLE_W
        };
        // The strip tabs stop at the toggle. They also leave the
        // brand its smallest readable place — one char plus the
        // ellipsis, or the whole brand when it is shorter — so an
        // over-long strip clips its last tab with an ellipsis and
        // drops the tabs after it instead of covering the brand.
        let brand_min = brand_chars.min(2) as f32 * cell;
        let strip_limit = self.toggle.x - brand_min;
        let tab_h = (TITLE_H - 2.0 * STRIP_TAB_INSET).max(1.0);
        let mut x = px + PAD;
        for (name_index, name) in strip.names().iter().enumerate() {
            if x >= strip_limit {
                break;
            }
            let natural = (text_cells(name, cell) + TAB_PAD).max(1.0);
            let w = natural.min(strip_limit - x);
            let cells = cells_in(w - TAB_PAD, cell);
            if w < natural && cells == 0 {
                break;
            }
            self.strip_tabs.push(ChromeItem {
                name_index,
                rect: PaintRect::new(x, py + STRIP_TAB_INSET, w, tab_h),
                cells,
                text_origin: [x + TAB_TEXT_DX, py + TITLE_TEXT_DY],
            });
            x += w;
        }
        // The brand slot ends one PAD short of the panel's right
        // edge (frozen `stripSegments`). Its width reserves the
        // brand text, one PAD, and the toggle square. When the
        // tabs reach their limit the brand starts there and clips
        // to the cells left before the toggle, which the limit
        // keeps at the minimum above, so it never disappears.
        let brand_x = x.max(px + pw - PAD - brand_reserve);
        if strip.status().is_some() {
            let slot = PaintRect::new(x, py, (brand_x - x).max(0.0), TITLE_H);
            self.strip_status = Some(PaintSlot {
                rect: slot,
                cells: cells_in(slot.w, cell).saturating_sub(1),
            });
        }
        if brand_chars > 0 {
            self.strip_brand = Some(PaintSlot {
                rect: PaintRect::new(brand_x, py, (px + pw - PAD - brand_x).max(0.0), TITLE_H),
                cells: cells_in(self.toggle.x - brand_x, cell),
            });
        }
    }

    /// One tab band's entries, laid out from the band's left inset and
    /// stopping at the panel's right edge less [`PAD`]. The last entry
    /// that reaches it clips with an ellipsis; the entries after it are
    /// not laid out. Returns the content top the next band starts at.
    fn compute_band(
        &mut self,
        band: ChromeBandView<'_>,
        band_index: usize,
        cell: f32,
        px: f32,
        pw: f32,
        content_top: f32,
    ) -> f32 {
        if band.names().is_empty() {
            return content_top;
        }
        let band_limit = px + pw - PAD;
        let mut x = px + TAB_X0;
        for (name_index, name) in band.names().iter().enumerate() {
            if x >= band_limit {
                break;
            }
            let natural = (text_cells(name, cell) + TAB_PAD).max(1.0);
            let w = natural.min(band_limit - x);
            let cells = cells_in(w - TAB_PAD, cell);
            if w < natural && cells == 0 {
                break;
            }
            let rect = PaintRect::new(x, content_top + TAB_INSET, w, TAB_H);
            self.tabs.push(TabItem {
                band_index,
                entry: ChromeItem {
                    name_index,
                    rect,
                    cells,
                    text_origin: [rect.x + TAB_TEXT_DX, rect.y + TAB_TEXT_DY],
                },
            });
            x += w + TAB_GAP;
        }
        content_top + TAB_INSET + TAB_H + TAB_TRAIL
    }

    /// The rail's area and its evenly-split entries, when the paint has
    /// a rail with names. Returns the body's left, right and width: the
    /// rail takes [`RAIL_W`] off the left when it is there.
    fn compute_rail(
        &mut self,
        rail: Option<ChromeBandView<'_>>,
        content_top: f32,
        panel_bottom: f32,
        cell: f32,
        px: f32,
        pw: f32,
    ) -> (f32, f32, f32) {
        let Some(rail) = rail else {
            let body_left = px + PAD;
            let body_right = px + pw - PAD;
            return (body_left, body_right, (body_right - body_left).max(1.0));
        };
        let rail_h = (panel_bottom - content_top - LINE).max(0.0);
        let area = PaintRect::new(
            px + RAIL_INSET,
            content_top,
            RAIL_W - 2.0 * RAIL_INSET,
            rail_h,
        );
        self.rail_rect = Some(area);
        let slot_h = rail_h / rail.names().len() as f32;
        for name_index in 0..rail.names().len() {
            let rect = PaintRect::new(
                area.x,
                content_top + slot_h * name_index as f32,
                area.w,
                slot_h,
            );
            self.rail.push(ChromeItem {
                name_index,
                rect,
                cells: cells_in(rect.w - RAIL_TEXT_DX, cell),
                text_origin: [rect.x + RAIL_TEXT_DX, rect.y + rect.h * RAIL_TEXT_TOP_FRAC],
            });
        }
        let body_left = px + PAD + RAIL_W;
        let body_right = px + pw - PAD;
        (body_left, body_right, (body_right - body_left).max(1.0))
    }

    /// Plan every advertised button, then flow the kept ones. A paint
    /// with more buttons than rows drops its last script buttons first;
    /// the host controls are never dropped. Returns the flow's row count.
    fn compute_buttons<'a>(
        &mut self,
        buttons: impl ExactSizeIterator<Item = PaintButtonView<'a>>,
        body_left: f32,
        body_right: f32,
        content_top: f32,
        content_bottom: f32,
        cell: f32,
    ) -> usize {
        for (index, button) in buttons.enumerate() {
            self.button_plans.push(ButtonPlan {
                index,
                width: (text_cells(button.label(), cell) + BUTTON_PAD).max(1.0),
                is_host: button.control().is_some(),
                keep: true,
            });
        }
        // Buttons get at most the rows that fit the content area. A
        // paint with more buttons than rows drops its last script
        // buttons first. The host controls are never dropped: a
        // paint that advertises them always keeps at least their
        // row, even when tab bands or text rows have already used
        // the whole content area. That row then ends at the content
        // bottom (below), over the place the bands and rows wanted.
        let has_host = self.button_plans.iter().any(|plan| plan.is_host);
        let avail_h = content_bottom - content_top - BUTTON_TOP_GAP;
        let fit_rows = if avail_h < BUTTON_H {
            0
        } else {
            1 + ((avail_h - BUTTON_H) / BUTTON_ROW_ADVANCE) as usize
        };
        let max_button_rows = if has_host { fit_rows.max(1) } else { fit_rows };
        let mut button_rows = flow_buttons(
            &self.button_plans,
            &mut self.buttons,
            body_left,
            body_right,
            cell,
        );
        while button_rows > max_button_rows {
            let drop_at = self
                .button_plans
                .iter()
                .rposition(|plan| plan.keep && !plan.is_host);
            match drop_at {
                Some(at) => self.button_plans[at].keep = false,
                None => break,
            }
            button_rows = flow_buttons(
                &self.button_plans,
                &mut self.buttons,
                body_left,
                body_right,
                cell,
            );
        }
        button_rows
    }

    /// The button flow's place over the text rows, and the rows it
    /// leaves visible. The flow sits under the text rows when it fits
    /// there. When it does not fit, it moves up to end at the content
    /// bottom, and the text rows that would pass under it are not
    /// drawn. The reserved host row of a paint whose tab bands pass the
    /// content bottom ends there too: it never starts above the body,
    /// and the tab bands that would pass under it are dropped, so no
    /// band entry keeps a click target under the controls.
    fn place_button_flow(
        &mut self,
        lines: &[String],
        button_rows: usize,
        content_top: f32,
        content_bottom: f32,
        py: f32,
    ) -> usize {
        let rows_fit = cells_in(content_bottom - content_top, LINE);
        let mut visible = lines.len().min(rows_fit);
        if button_rows > 0 {
            let flow_h = (button_rows - 1) as f32 * BUTTON_ROW_ADVANCE + BUTTON_H;
            let natural_top = content_top + visible as f32 * LINE + BUTTON_TOP_GAP;
            let flow_top = natural_top.min(content_bottom - flow_h).max(py + TITLE_H);
            visible = visible.min(cells_in(flow_top - BUTTON_TOP_GAP - content_top, LINE));
            self.tabs
                .retain(|tab| tab.rect().bottom() <= flow_top + 0.01);
            for button in &mut self.buttons {
                button.rect.y += flow_top;
            }
        }
        visible
    }

    /// The visible text rows, top to bottom, each with the cells its
    /// text may use.
    fn push_rows(
        &mut self,
        body_left: f32,
        body_w: f32,
        content_top: f32,
        visible: usize,
        cell: f32,
    ) {
        let row_cells = cells_in(body_w, cell);
        for index in 0..visible {
            self.rows.push(RowItem {
                index,
                rect: PaintRect::new(body_left, content_top + index as f32 * LINE, body_w, LINE),
                cells: row_cells,
            });
        }
    }

    /// The footer's place: its text ends at the panel's right edge less
    /// [`PAD`], drawn from the origin its char count leaves.
    fn compute_footer(&mut self, footer: &str, cell: f32, px: f32, pw: f32, panel_bottom: f32) {
        let cells = cells_in(pw - 2.0 * PAD, cell);
        let drawn = footer.chars().count().min(cells);
        self.footer = Some(FooterLayout {
            origin: [
                px + pw - PAD - drawn as f32 * cell,
                panel_bottom - FOOTER_H + TEXT_DY,
            ],
            cells,
        });
    }
}
