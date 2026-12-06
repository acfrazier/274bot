//! Script-paint overlay for the Game Image.
//!
//! Structured Paint is drawn on the Game window draw list over the client's
//! chatbox rect — never a second ImGui window and never pixels on the
//! 765×503 game texture. Canvas ops rasterize to a small cached transparent
//! texture over the applet, using the same native font as measureText.
//!
//! The style and the layout live in `frontend-core`
//! (`scripts::paint_style`, `scripts::PaintLayout`). This module only
//! draws: it measures one cell width, asks the layout for the frame's
//! applet-space rectangles, maps each one with `min + v * s`, draws
//! fills, borders and text on the draw list, and hit-tests the same
//! rectangles. Every label takes the body font size on the draw list,
//! so no text is scaled twice on a scaled display.

use dear_imgui_rs::{DrawListMut, MouseButton, Ui};

mod canvas;

use canvas::CanvasGpu;
use frontend_core::scripts::paint_style as style;
use frontend_core::scripts::{
    clipped_prefix, CanvasCache, ChromeBandView, PaintLayout, PaintRect, PaintView, TabItem,
};

use crate::game_view::{FrameGpu, APPLET_H, APPLET_W};
use crate::theme::PANEL_FONT_SIZE;

/// Applet-space chatbox rect `(x, y, w, h)` the client reserves for game
/// chat on the 765×503 stage.
pub const CHATBOX: [f32; 4] = style::PANEL_RECT;

/// One script-paint interaction the overlay detected this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaintFrameHit {
    /// The `index`-th advertised paint button; the core decides what it
    /// does ([`frontend_core::scripts::PaintView::activate`]).
    Button(usize),
    /// Persistent strip/rail/tabs selection (`paint_select`).
    Select { key: String, name: String },
}

/// (`min` = the Image widget's top-left corner, `size` = its display
/// size, which is native 765×503 in single-bot mode and fitted to the cell
/// in Grid mode).
pub fn chatbox_rect(min: [f32; 2], size: [f32; 2]) -> [f32; 4] {
    let sx = size[0] / APPLET_W as f32;
    let sy = size[1] / APPLET_H as f32;
    [
        min[0] + CHATBOX[0] * sx,
        min[1] + CHATBOX[1] * sy,
        CHATBOX[2] * sx,
        CHATBOX[3] * sy,
    ]
}

/// Uniform scale for structured paint text/padding/hit targets from the
/// Game Image display size. `fit_applet` keeps aspect so sx == sy; `min`
/// avoids stretching glyphs if a non-matching rect is passed.
pub fn paint_uniform_scale(size: [f32; 2]) -> f32 {
    (size[0] / APPLET_W as f32)
        .min(size[1] / APPLET_H as f32)
        .max(0.01)
}

/// The measured cell width in applet pixels: the width of "0" at the
/// body font size. The layout counts every text width in these cells.
fn cell_width(ui: &Ui) -> f32 {
    ui.baked_font(ui.current_font(), PANEL_FONT_SIZE)
        .expect("panel uses a managed font atlas")
        .char_advance('0')
        .expect("the panel font has the digit zero")
}

/// An sRGB palette colour as the draw list's float colour.
fn rgba(colour: [u8; 4]) -> [f32; 4] {
    [
        colour[0] as f32 / 255.0,
        colour[1] as f32 / 255.0,
        colour[2] as f32 / 255.0,
        colour[3] as f32 / 255.0,
    ]
}

/// An opaque sRGB colour as the draw list's float colour.
fn rgb(colour: [u8; 3]) -> [f32; 4] {
    [
        colour[0] as f32 / 255.0,
        colour[1] as f32 / 255.0,
        colour[2] as f32 / 255.0,
        1.0,
    ]
}

/// Map one applet-space rect to screen corners `[min_x, min_y, max_x,
/// max_y]` at the Game Image's display rect.
fn screen_rect(rect: PaintRect, min: [f32; 2], s: f32) -> [f32; 4] {
    [
        min[0] + rect.x() * s,
        min[1] + rect.y() * s,
        min[0] + rect.right() * s,
        min[1] + rect.bottom() * s,
    ]
}

/// Map one applet-space point to a screen point.
fn screen_point(x: f32, y: f32, min: [f32; 2], s: f32) -> [f32; 2] {
    [min[0] + x * s, min[1] + y * s]
}

fn fill_rect(dl: &DrawListMut<'_>, rect: [f32; 4], colour: [f32; 4]) {
    dl.add_rect([rect[0], rect[1]], [rect[2], rect[3]], colour)
        .filled(true)
        .build();
}

fn border_rect(dl: &DrawListMut<'_>, rect: [f32; 4], colour: [f32; 4], thickness: f32) {
    dl.add_rect([rect[0], rect[1]], [rect[2], rect[3]], colour)
        .thickness(thickness)
        .build();
}

fn hovered(ui: &Ui, rect: [f32; 4]) -> bool {
    ui.is_mouse_hovering_rect([rect[0], rect[1]], [rect[2], rect[3]])
}

/// One frame's text painter: the draw list, the body font size and the
/// screen cell width every paint text item shares.
struct Painter<'u> {
    ui: &'u Ui,
    dl: &'u DrawListMut<'u>,
    font_sz: f32,
    cell_screen: f32,
}

impl Painter<'_> {
    /// Draw `text` at screen point `pos`, clipped to `cells` cells. A
    /// clipped text draws its prefix and then "…" in the last cell, so
    /// a reader always sees that text was cut. `bold` draws the text
    /// twice, one physical pixel apart (the panel has no bold face).
    /// Returns the drawn width in screen pixels.
    fn text(&self, pos: [f32; 2], colour: [f32; 4], text: &str, cells: usize, bold: bool) -> f32 {
        let (prefix, ellipsis) = clipped_prefix(text, cells);
        if prefix.is_empty() && !ellipsis {
            return 0.0;
        }
        let font = self.ui.current_font();
        let mut drawn = 0usize;
        if !prefix.is_empty() {
            self.dl
                .add_text_with_font(font, self.font_sz, pos, colour, prefix, 0.0, None);
            if bold {
                self.dl.add_text_with_font(
                    font,
                    self.font_sz,
                    [pos[0] + 1.0, pos[1]],
                    colour,
                    prefix,
                    0.0,
                    None,
                );
            }
            drawn = prefix.chars().count();
        }
        if ellipsis {
            let at = [pos[0] + drawn as f32 * self.cell_screen, pos[1]];
            self.dl
                .add_text_with_font(font, self.font_sz, at, colour, "…", 0.0, None);
            if bold {
                self.dl.add_text_with_font(
                    font,
                    self.font_sz,
                    [at[0] + 1.0, at[1]],
                    colour,
                    "…",
                    0.0,
                    None,
                );
            }
            drawn += 1;
        }
        drawn as f32 * self.cell_screen + if bold { 1.0 } else { 0.0 }
    }
}

/// One chrome entry a test can find again: which band and name a hit
/// rect belongs to. Production frames keep no such list. They build a
/// selection's store key only on the click itself.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChromeHit {
    Strip(usize),
    Tabs { band: usize, name: usize },
    Rail(usize),
}

/// The shared per-frame drawing state the chrome sections use: the UI,
/// the applet→screen mapping, the accent colour and whether the mouse
/// button is down this frame.
struct ChromeCtx<'a> {
    ui: &'a Ui,
    min: [f32; 2],
    s: f32,
    accent: [f32; 4],
    clicked: bool,
}

/// Whether a paint view has anything structured to draw.
fn has_structured_paint(paint: &PaintView<'_>) -> bool {
    paint.title().is_some()
        || !paint.lines().is_empty()
        || paint.buttons().len() != 0
        || paint.strip().is_some()
        || paint.rail().is_some_and(|rail| !rail.names().is_empty())
        || paint.footer().is_some()
        || paint.tabs().len() != 0
}

/// Cached script-paint overlay for the focused slot.
pub struct PaintOverlay {
    /// `true` = title-only (rs2b0t `paint:collapsed`). View-local: reset
    /// when the paint goes away.
    collapsed: bool,
    /// The frame's layout, refilled each frame. Its buffers are reused,
    /// so a steady frame allocates nothing.
    layout: PaintLayout,
    /// Whether the pointer was inside the drawn paint panel on the
    /// last frame. The Game panes read this after the overlay: a
    /// press inside the panel belongs to the paint, so its mouse
    /// buttons are not also streamed to the game under it.
    pointer_inside_panel: bool,
    /// The paint's title + rows submitted this frame (empty while
    /// collapsed or when no paint is showing). The GPU-less tests assert
    /// on this mirror of the window text. Its strings are refilled in
    /// place, so the mirror itself allocates nothing on a steady frame.
    #[cfg(test)]
    lines: Vec<String>,
    #[cfg(test)]
    lines_len: usize,
    /// Advertised button labels drawn this frame (empty while collapsed).
    #[cfg(test)]
    button_labels: Vec<String>,
    #[cfg(test)]
    button_labels_len: usize,
    /// Screen-space button rects `(min, max)` for GPU-less click tests.
    #[cfg(test)]
    button_hits: Vec<[f32; 4]>,
    /// Chrome hit targets for GPU-less click tests.
    #[cfg(test)]
    chrome_hits: Vec<(ChromeHit, [f32; 4])>,
    #[cfg(test)]
    strip_status_label_rect: Option<[f32; 4]>,
    #[cfg(test)]
    strip_brand_label_rect: Option<[f32; 4]>,
    /// Screen-space canvas dest `(x, y, w, h)` this frame, if any.
    canvas_dest: Option<[f32; 4]>,
    /// Applet-space dirty rect this frame, if any.
    canvas_dirty: Option<[i32; 4]>,
    last_ops: CanvasCache,
    last_dirty: Option<[i32; 4]>,
    canvas_gpu: Option<CanvasGpu>,
    #[cfg(test)]
    rasterize_calls: u32,
    #[cfg(test)]
    upload_calls: u32,
}

/// Refill `slots` entry `len` with `text`, reusing its buffer, and
/// count it. A frame ends by truncating to the count it wrote.
#[cfg(test)]
fn mirror_text(slots: &mut Vec<String>, len: &mut usize, text: &str) {
    match slots.get_mut(*len) {
        Some(slot) => {
            if slot != text {
                slot.clear();
                slot.push_str(text);
            }
        }
        None => slots.push(text.to_owned()),
    }
    *len += 1;
}

impl PaintOverlay {
    pub fn new() -> Self {
        Self {
            collapsed: false,
            layout: PaintLayout::new(),
            pointer_inside_panel: false,
            #[cfg(test)]
            lines: Vec::new(),
            #[cfg(test)]
            lines_len: 0,
            #[cfg(test)]
            button_labels: Vec::new(),
            #[cfg(test)]
            button_labels_len: 0,
            #[cfg(test)]
            button_hits: Vec::new(),
            #[cfg(test)]
            chrome_hits: Vec::new(),
            #[cfg(test)]
            strip_status_label_rect: None,
            #[cfg(test)]
            strip_brand_label_rect: None,
            canvas_dest: None,
            canvas_dirty: None,
            last_ops: CanvasCache::default(),
            last_dirty: None,
            canvas_gpu: None,
            #[cfg(test)]
            rasterize_calls: 0,
            #[cfg(test)]
            upload_calls: 0,
        }
    }

    /// Close this frame's test mirrors at the counts the frame wrote.
    #[cfg(test)]
    fn finish_mirrors(&mut self) {
        self.lines.truncate(self.lines_len);
        self.button_labels.truncate(self.button_labels_len);
    }

    #[cfg(test)]
    pub fn canvas_gpu_alive(&self) -> bool {
        self.canvas_gpu.is_some()
    }

    #[cfg(test)]
    pub fn rasterize_calls(&self) -> u32 {
        self.rasterize_calls
    }

    #[cfg(test)]
    pub fn upload_calls(&self) -> u32 {
        self.upload_calls
    }

    /// Whether the pointer was inside the drawn paint panel on the
    /// last [`frame`](Self::frame) call. A press that starts while
    /// this is true is the paint's (a button, the toggle, a tab, or
    /// the panel itself) and must not reach the game. A release is
    /// not decided here. It follows the press that started it.
    pub fn pointer_inside_panel(&self) -> bool {
        self.pointer_inside_panel
    }

    /// Draw the focused slot's paint over the Game Image. `min`/`size`
    /// are the Image widget's display rect. No-op without a paint. Returns
    /// the advertised button id clicked this frame, if any.
    pub fn frame(
        &mut self,
        ui: &Ui,
        gpu: Option<&mut dyn FrameGpu>,
        paint: Option<PaintView<'_>>,
        min: [f32; 2],
        size: [f32; 2],
    ) -> Option<(PaintFrameHit, u64)> {
        #[cfg(test)]
        {
            self.lines_len = 0;
            self.button_labels_len = 0;
            self.button_hits.clear();
            self.chrome_hits.clear();
            self.strip_status_label_rect = None;
            self.strip_brand_label_rect = None;
        }
        self.canvas_dest = None;
        self.canvas_dirty = None;
        self.pointer_inside_panel = false;

        let structured = paint.filter(has_structured_paint);
        let canvas_ops = paint.map(|p| p.canvas()).filter(|ops| !ops.is_empty());

        if structured.is_none() && canvas_ops.is_none() {
            self.collapsed = false;
            if let Some(gpu) = gpu {
                self.release_canvas(gpu);
            } else {
                self.last_ops.clear();
            }
            #[cfg(test)]
            self.finish_mirrors();
            return None;
        }

        self.draw_canvas(ui, gpu, canvas_ops, min, size);

        let Some(paint) = structured else {
            #[cfg(test)]
            self.finish_mirrors();
            return None;
        };
        let (chrome_click, button_click) = self.draw_structured(ui, paint, min, size);
        #[cfg(test)]
        self.finish_mirrors();
        if let Some(hit) = chrome_click {
            Some((hit, paint.generation()))
        } else {
            button_click.map(|index| (PaintFrameHit::Button(index), paint.generation()))
        }
    }

    /// The structured paint panel: scale, layout, the panel background and
    /// title chrome, and the collapsed body. Returns the selection and
    /// button clicks recorded this frame.
    fn draw_structured(
        &mut self,
        ui: &Ui,
        paint: PaintView<'_>,
        min: [f32; 2],
        size: [f32; 2],
    ) -> (Option<PaintFrameHit>, Option<usize>) {
        let s = paint_uniform_scale(size);
        let font_sz = (PANEL_FONT_SIZE * s).max(1.0);
        let cell_w = cell_width(ui);
        let cell_screen = cell_w * s;
        let accent = rgb(paint.accent_rgb().unwrap_or(style::DEFAULT_ACCENT));
        let toggle_hovered = self.compute_layout(ui, paint, min, s, cell_w);
        let clicked = ui.is_mouse_clicked(MouseButton::Left);
        let dl = ui.get_window_draw_list();
        let painter = Painter {
            ui,
            dl: &dl,
            font_sz,
            cell_screen,
        };
        let ctx = ChromeCtx {
            ui,
            min,
            s,
            accent,
            clicked,
        };
        let panel_rect = screen_rect(self.layout.panel(), min, s);
        self.pointer_inside_panel = hovered(ui, panel_rect);
        let _clip = dl.push_clip_rect(
            [panel_rect[0], panel_rect[1]],
            [panel_rect[2], panel_rect[3]],
            true,
        );
        fill_rect(&dl, panel_rect, rgba(style::BG));
        let title_rect = screen_rect(self.layout.title_bar(), min, s);
        fill_rect(&dl, title_rect, rgba(style::TITLE_BG));
        border_rect(&dl, panel_rect, rgba(style::BORDER), s);
        border_rect(&dl, title_rect, rgba(style::BORDER), s);
        let title_text_y = self.layout.title_bar().y() + style::TITLE_TEXT_DY;
        let mut chrome_click: Option<PaintFrameHit> = None;
        let mut button_click: Option<usize> = None;
        if let Some(hit) =
            self.draw_title_chrome(&ctx, &painter, paint, title_text_y, toggle_hovered)
        {
            chrome_click = Some(hit);
        }
        if !self.collapsed {
            self.draw_body(&ctx, &painter, paint, &mut chrome_click, &mut button_click);
        }
        (chrome_click, button_click)
    }

    /// Compute the layout for the current collapse state and handle the
    /// collapse toggle click. Returns whether the toggle is hovered.
    ///
    /// Collapse acts on mouse down, only inside the toggle square.
    /// A click flips the state and this same frame draws the result.
    fn compute_layout(
        &mut self,
        ui: &Ui,
        paint: PaintView<'_>,
        min: [f32; 2],
        s: f32,
        cell_w: f32,
    ) -> bool {
        self.layout.compute(paint, self.collapsed, cell_w);
        let toggle_rect = screen_rect(self.layout.toggle(), min, s);
        let toggle_hovered = hovered(ui, toggle_rect);
        if toggle_hovered && ui.is_mouse_clicked(MouseButton::Left) {
            self.collapsed = !self.collapsed;
            self.layout.compute(paint, self.collapsed, cell_w);
        }
        toggle_hovered
    }

    /// The title-bar chrome: the strip tabs and status/brand, or the plain
    /// title, plus the collapse toggle glyph. Returns the selection click.
    fn draw_title_chrome(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        paint: PaintView<'_>,
        title_text_y: f32,
        toggle_hovered: bool,
    ) -> Option<PaintFrameHit> {
        let mut click = None;
        if let Some(strip) = paint.strip() {
            click = self.draw_strip_tabs(ctx, painter, strip);
            let brand = strip.brand().or_else(|| paint.title()).unwrap_or("");
            self.draw_strip_extra(ctx, painter, strip, brand);
        } else if let Some(title) = paint.title() {
            painter.text(
                screen_point(
                    self.layout.title_bar().x() + style::PAD,
                    title_text_y,
                    ctx.min,
                    ctx.s,
                ),
                ctx.accent,
                title,
                self.layout.title_cells(),
                true,
            );
        }
        painter.text(
            screen_point(
                self.layout.toggle().x() + style::TOGGLE_TEXT_DX,
                title_text_y,
                ctx.min,
                ctx.s,
            ),
            if toggle_hovered {
                rgba(style::FG)
            } else {
                rgba(style::FG_DIM)
            },
            if self.collapsed { "+" } else { "-" },
            usize::MAX,
            false,
        );
        click
    }

    /// The expanded body: the text mirrors, the tab and rail bands, the
    /// text rows, the buttons and the footer.
    fn draw_body(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        paint: PaintView<'_>,
        chrome_click: &mut Option<PaintFrameHit>,
        button_click: &mut Option<usize>,
    ) {
        #[cfg(test)]
        {
            if paint.strip().is_none() {
                if let Some(title) = paint.title() {
                    mirror_text(&mut self.lines, &mut self.lines_len, title);
                }
            }
            for row in paint.lines() {
                mirror_text(&mut self.lines, &mut self.lines_len, row);
            }
            for button in paint.buttons() {
                mirror_text(
                    &mut self.button_labels,
                    &mut self.button_labels_len,
                    button.label(),
                );
            }
        }
        for at in 0..self.layout.tabs().len() {
            let item = self.layout.tabs()[at];
            let Some(band) = paint.tabs().nth(item.band_index()) else {
                continue;
            };
            if let Some(hit) = self.draw_tab(ctx, painter, item, band) {
                *chrome_click = Some(hit);
            }
        }
        if let Some(rail) = paint.rail() {
            if let Some(hit) = self.draw_rail(ctx, painter, rail) {
                *chrome_click = Some(hit);
            }
        }
        self.draw_rows(ctx, painter, paint);
        self.draw_buttons(ctx, painter, paint, button_click);
        self.draw_footer(ctx, painter, paint);
    }

    /// The strip's tabs: hot/over fill, bold name and the selection click.
    fn draw_strip_tabs(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        strip: ChromeBandView<'_>,
    ) -> Option<PaintFrameHit> {
        let mut click = None;
        for at in 0..self.layout.strip_tabs().len() {
            let item = self.layout.strip_tabs()[at];
            let name = &strip.names()[item.name_index()];
            let rect = screen_rect(item.rect(), ctx.min, ctx.s);
            let active = strip.selected() == name.as_str();
            let over = hovered(ctx.ui, rect);
            if active {
                fill_rect(painter.dl, rect, rgba(style::WIDGET_HOT));
            } else if over {
                fill_rect(painter.dl, rect, rgba(style::WIDGET));
            }
            let origin = item.text_origin();
            painter.text(
                screen_point(origin[0], origin[1], ctx.min, ctx.s),
                if active {
                    ctx.accent
                } else {
                    rgba(style::FG_DIM)
                },
                name,
                item.cells(),
                true,
            );
            #[cfg(test)]
            self.chrome_hits
                .push((ChromeHit::Strip(item.name_index()), rect));
            if over && ctx.clicked {
                click = Some(PaintFrameHit::Select {
                    key: format!("strip:{}", strip.id()),
                    name: name.clone(),
                });
            }
        }
        click
    }

    /// The strip's status and brand labels in the title bar.
    fn draw_strip_extra(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        strip: ChromeBandView<'_>,
        brand: &str,
    ) {
        let title_text_y = self.layout.title_bar().y() + style::TITLE_TEXT_DY;

        if let (Some(status), Some(slot)) = (strip.status(), self.layout.strip_status()) {
            let pos = screen_point(slot.rect().x(), title_text_y, ctx.min, ctx.s);
            let _drawn = painter.text(pos, rgba(style::STATUS), status, slot.cells(), false);
            #[cfg(test)]
            if _drawn > 0.0 {
                self.strip_status_label_rect =
                    Some([pos[0], pos[1], pos[0] + _drawn, pos[1] + painter.font_sz]);
            }
        }
        if let Some(slot) = self.layout.strip_brand() {
            let pos = screen_point(slot.rect().x(), title_text_y, ctx.min, ctx.s);
            let _drawn = painter.text(pos, ctx.accent, brand, slot.cells(), true);
            #[cfg(test)]
            {
                mirror_text(&mut self.lines, &mut self.lines_len, brand);
                self.strip_brand_label_rect =
                    Some([pos[0], pos[1], pos[0] + _drawn, pos[1] + painter.font_sz]);
            }
        }
    }

    /// One tab of a band: hot/over fill, underline and the selection click.
    fn draw_tab(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        item: TabItem,
        band: ChromeBandView<'_>,
    ) -> Option<PaintFrameHit> {
        let name = &band.names()[item.name_index()];
        let rect = screen_rect(item.rect(), ctx.min, ctx.s);
        let active = band.selected() == name.as_str();
        let over = hovered(ctx.ui, rect);
        if active {
            fill_rect(painter.dl, rect, rgba(style::WIDGET_HOT));
            fill_rect(
                painter.dl,
                [
                    rect[0],
                    rect[3] - style::TAB_UNDERLINE_H * ctx.s,
                    rect[2],
                    rect[3],
                ],
                ctx.accent,
            );
        } else if over {
            fill_rect(painter.dl, rect, rgba(style::WIDGET));
        }
        let origin = item.text_origin();
        painter.text(
            screen_point(origin[0], origin[1], ctx.min, ctx.s),
            if active {
                rgba(style::WHITE)
            } else {
                rgba(style::FG_DIM)
            },
            name,
            item.cells(),
            false,
        );
        #[cfg(test)]
        self.chrome_hits.push((
            ChromeHit::Tabs {
                band: item.band_index(),
                name: item.name_index(),
            },
            rect,
        ));
        if over && ctx.clicked {
            return Some(PaintFrameHit::Select {
                key: format!("tabs:{}", band.id()),
                name: name.clone(),
            });
        }
        None
    }

    /// The rail's entries: hot/over fill, marker and the selection click.
    fn draw_rail(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        rail: ChromeBandView<'_>,
    ) -> Option<PaintFrameHit> {
        let mut click = None;
        for at in 0..self.layout.rail().len() {
            let item = self.layout.rail()[at];
            let name = &rail.names()[item.name_index()];
            let rect = screen_rect(item.rect(), ctx.min, ctx.s);
            let active = rail.selected() == name.as_str();
            let over = hovered(ctx.ui, rect);
            if active {
                fill_rect(painter.dl, rect, rgba(style::WIDGET_HOT));
                fill_rect(
                    painter.dl,
                    [
                        rect[0],
                        rect[1],
                        rect[0] + style::RAIL_MARKER_W * ctx.s,
                        rect[3],
                    ],
                    ctx.accent,
                );
            } else if over {
                fill_rect(painter.dl, rect, rgba(style::WIDGET));
            }
            let origin = item.text_origin();
            painter.text(
                screen_point(origin[0], origin[1], ctx.min, ctx.s),
                if active {
                    rgba(style::WHITE)
                } else {
                    rgba(style::FG_DIM)
                },
                name,
                item.cells(),
                false,
            );
            #[cfg(test)]
            self.chrome_hits
                .push((ChromeHit::Rail(item.name_index()), rect));
            if over && ctx.clicked {
                click = Some(PaintFrameHit::Select {
                    key: format!("rail:{}", rail.id()),
                    name: name.clone(),
                });
            }
        }
        click
    }

    /// The paint's text rows.
    fn draw_rows(&self, ctx: &ChromeCtx<'_>, painter: &Painter<'_>, paint: PaintView<'_>) {
        for at in 0..self.layout.rows().len() {
            let item = self.layout.rows()[at];
            painter.text(
                screen_point(
                    item.rect().x(),
                    item.rect().y() + style::TEXT_DY,
                    ctx.min,
                    ctx.s,
                ),
                rgba(style::FG),
                &paint.lines()[item.index()],
                item.cells(),
                false,
            );
        }
    }

    /// The advertised paint buttons and their clicks.
    fn draw_buttons(
        &mut self,
        ctx: &ChromeCtx<'_>,
        painter: &Painter<'_>,
        paint: PaintView<'_>,
        button_click: &mut Option<usize>,
    ) {
        for at in 0..self.layout.buttons().len() {
            let item = self.layout.buttons()[at];
            let Some(button) = paint.buttons().nth(item.index()) else {
                continue;
            };
            let rect = screen_rect(item.rect(), ctx.min, ctx.s);
            let over = hovered(ctx.ui, rect);
            fill_rect(
                painter.dl,
                rect,
                if button.enabled() && over {
                    rgba(style::WIDGET_HOT)
                } else {
                    rgba(style::WIDGET)
                },
            );
            border_rect(painter.dl, rect, rgba(style::BORDER), ctx.s);
            painter.text(
                screen_point(
                    item.rect().x() + style::BUTTON_TEXT_DX,
                    item.rect().y() + style::BUTTON_TEXT_DY,
                    ctx.min,
                    ctx.s,
                ),
                if button.enabled() {
                    rgba(style::FG)
                } else {
                    rgba(style::FG_DIM)
                },
                button.label(),
                item.label_cells(),
                false,
            );
            #[cfg(test)]
            self.button_hits.push(rect);
            if button.enabled() && over && ctx.clicked {
                *button_click = Some(item.index());
            }
        }
    }

    /// The footer line.
    fn draw_footer(&self, ctx: &ChromeCtx<'_>, painter: &Painter<'_>, paint: PaintView<'_>) {
        if let (Some(footer), Some(place)) = (paint.footer(), self.layout.footer()) {
            let origin = place.origin();
            painter.text(
                screen_point(origin[0], origin[1], ctx.min, ctx.s),
                rgba(style::FG_DIM),
                footer,
                place.cells(),
                false,
            );
        }
    }
}

impl Default for PaintOverlay {
    fn default() -> Self {
        Self::new()
    }
}
