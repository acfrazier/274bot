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
use dear_imgui_wgpu::ExternalTextureId;
use frontend_core::scripts::paint_style as style;
use frontend_core::scripts::{
    clipped_prefix, map_applet_rect, CanvasCache, CanvasOps, CanvasRaster, PaintLayout, PaintRect,
    PaintView,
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

struct CanvasGpu {
    texture: wgpu::Texture,
    tex_id: ExternalTextureId,
    w: u32,
    h: u32,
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

    /// Unregister the cached canvas texture (Stop / owner teardown).
    pub fn release_canvas(&mut self, gpu: &mut dyn FrameGpu) {
        if let Some(cached) = self.canvas_gpu.take() {
            gpu.unregister_texture(cached.tex_id);
        }
        self.last_ops.clear();
        self.last_dirty = None;
        self.canvas_dest = None;
        self.canvas_dirty = None;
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

        let structured = paint.filter(|p| {
            p.title().is_some()
                || !p.lines().is_empty()
                || p.buttons().len() != 0
                || p.strip().is_some()
                || p.rail().is_some_and(|r| !r.names().is_empty())
                || p.footer().is_some()
                || p.tabs().len() != 0
        });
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

        if let Some(canvas_ops) = canvas_ops {
            let ops_unchanged = self.last_ops.same_as(canvas_ops);
            let dirty = if ops_unchanged {
                self.last_dirty
            } else {
                canvas_ops.dirty_bounds().inspect(|arr| {
                    self.last_dirty = Some(*arr);
                })
            };
            if let Some([dx, dy, dw, dh]) = dirty {
                self.canvas_dirty = Some([dx, dy, dw, dh]);
                let dest = map_applet_rect(min, size, dx, dy, dw, dh);
                self.canvas_dest = Some(dest);
                if let Some(gpu) = gpu {
                    let reuse_tex = ops_unchanged && self.canvas_gpu.is_some();
                    if !reuse_tex {
                        if let Some(raster) = canvas_ops.rasterize() {
                            #[cfg(test)]
                            {
                                self.rasterize_calls = self.rasterize_calls.saturating_add(1);
                            }
                            self.sync_canvas_texture(gpu, &raster, canvas_ops);
                        }
                    }
                    if let Some(cached) = &self.canvas_gpu {
                        let dl = ui.get_window_draw_list();
                        dl.add_image(
                            cached.tex_id.texture_id(),
                            [dest[0], dest[1]],
                            [dest[0] + dest[2], dest[1] + dest[3]],
                            [0.0, 0.0],
                            [1.0, 1.0],
                            [1.0, 1.0, 1.0, 1.0],
                        );
                    }
                } else if !ops_unchanged {
                    self.last_ops.store(canvas_ops);
                }
            } else if let Some(gpu) = gpu {
                self.release_canvas(gpu);
            } else {
                self.last_ops.clear();
                self.last_dirty = None;
            }
        } else {
            if let Some(gpu) = gpu {
                self.release_canvas(gpu);
            } else {
                self.last_ops.clear();
                self.last_dirty = None;
            }
        }

        let Some(paint) = structured else {
            #[cfg(test)]
            self.finish_mirrors();
            return None;
        };
        let s = paint_uniform_scale(size);
        let font_sz = (PANEL_FONT_SIZE * s).max(1.0);
        let cell_w = cell_width(ui);
        let cell_screen = cell_w * s;
        let accent = rgb(paint.accent_rgb().unwrap_or(style::DEFAULT_ACCENT));
        self.layout.compute(paint, self.collapsed, cell_w);
        // Collapse acts on mouse down, only inside the toggle square.
        // A click flips the state and this same frame draws the result.
        let toggle_rect = screen_rect(self.layout.toggle(), min, s);
        let toggle_hovered = hovered(ui, toggle_rect);
        if toggle_hovered && ui.is_mouse_clicked(MouseButton::Left) {
            self.collapsed = !self.collapsed;
            self.layout.compute(paint, self.collapsed, cell_w);
        }
        let clicked = ui.is_mouse_clicked(MouseButton::Left);
        let dl = ui.get_window_draw_list();
        let painter = Painter {
            ui,
            dl: &dl,
            font_sz,
            cell_screen,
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

        if let Some(strip) = paint.strip() {
            for at in 0..self.layout.strip_tabs().len() {
                let item = self.layout.strip_tabs()[at];
                let name = &strip.names()[item.name_index()];
                let rect = screen_rect(item.rect(), min, s);
                let active = strip.selected() == name.as_str();
                let over = hovered(ui, rect);
                if active {
                    fill_rect(&dl, rect, rgba(style::WIDGET_HOT));
                } else if over {
                    fill_rect(&dl, rect, rgba(style::WIDGET));
                }
                let origin = item.text_origin();
                painter.text(
                    screen_point(origin[0], origin[1], min, s),
                    if active { accent } else { rgba(style::FG_DIM) },
                    name,
                    item.cells(),
                    true,
                );
                #[cfg(test)]
                self.chrome_hits
                    .push((ChromeHit::Strip(item.name_index()), rect));
                if over && clicked {
                    chrome_click = Some(PaintFrameHit::Select {
                        key: format!("strip:{}", strip.id()),
                        name: name.clone(),
                    });
                }
            }
            if let (Some(status), Some(slot)) = (strip.status(), self.layout.strip_status()) {
                let pos = screen_point(slot.rect().x(), title_text_y, min, s);
                let _drawn = painter.text(pos, rgba(style::STATUS), status, slot.cells(), false);
                #[cfg(test)]
                if _drawn > 0.0 {
                    self.strip_status_label_rect =
                        Some([pos[0], pos[1], pos[0] + _drawn, pos[1] + font_sz]);
                }
            }
            let brand = strip.brand().or_else(|| paint.title()).unwrap_or("");
            if let Some(slot) = self.layout.strip_brand() {
                let pos = screen_point(slot.rect().x(), title_text_y, min, s);
                let _drawn = painter.text(pos, accent, brand, slot.cells(), true);
                #[cfg(test)]
                {
                    mirror_text(&mut self.lines, &mut self.lines_len, brand);
                    self.strip_brand_label_rect =
                        Some([pos[0], pos[1], pos[0] + _drawn, pos[1] + font_sz]);
                }
            }
        } else if let Some(title) = paint.title() {
            painter.text(
                screen_point(
                    self.layout.title_bar().x() + style::PAD,
                    title_text_y,
                    min,
                    s,
                ),
                accent,
                title,
                self.layout.title_cells(),
                true,
            );
        }
        painter.text(
            screen_point(
                self.layout.toggle().x() + style::TOGGLE_TEXT_DX,
                title_text_y,
                min,
                s,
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

        if !self.collapsed {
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
                let name = &band.names()[item.name_index()];
                let rect = screen_rect(item.rect(), min, s);
                let active = band.selected() == name.as_str();
                let over = hovered(ui, rect);
                if active {
                    fill_rect(&dl, rect, rgba(style::WIDGET_HOT));
                    fill_rect(
                        &dl,
                        [
                            rect[0],
                            rect[3] - style::TAB_UNDERLINE_H * s,
                            rect[2],
                            rect[3],
                        ],
                        accent,
                    );
                } else if over {
                    fill_rect(&dl, rect, rgba(style::WIDGET));
                }
                let origin = item.text_origin();
                painter.text(
                    screen_point(origin[0], origin[1], min, s),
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
                if over && clicked {
                    chrome_click = Some(PaintFrameHit::Select {
                        key: format!("tabs:{}", band.id()),
                        name: name.clone(),
                    });
                }
            }
            if let Some(rail) = paint.rail() {
                for at in 0..self.layout.rail().len() {
                    let item = self.layout.rail()[at];
                    let name = &rail.names()[item.name_index()];
                    let rect = screen_rect(item.rect(), min, s);
                    let active = rail.selected() == name.as_str();
                    let over = hovered(ui, rect);
                    if active {
                        fill_rect(&dl, rect, rgba(style::WIDGET_HOT));
                        fill_rect(
                            &dl,
                            [
                                rect[0],
                                rect[1],
                                rect[0] + style::RAIL_MARKER_W * s,
                                rect[3],
                            ],
                            accent,
                        );
                    } else if over {
                        fill_rect(&dl, rect, rgba(style::WIDGET));
                    }
                    let origin = item.text_origin();
                    painter.text(
                        screen_point(origin[0], origin[1], min, s),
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
                    if over && clicked {
                        chrome_click = Some(PaintFrameHit::Select {
                            key: format!("rail:{}", rail.id()),
                            name: name.clone(),
                        });
                    }
                }
            }
            for at in 0..self.layout.rows().len() {
                let item = self.layout.rows()[at];
                painter.text(
                    screen_point(item.rect().x(), item.rect().y() + style::TEXT_DY, min, s),
                    rgba(style::FG),
                    &paint.lines()[item.index()],
                    item.cells(),
                    false,
                );
            }
            // Buttons act on mouse down only, inside their rect. A host
            // control the run does not take now draws with a dim label
            // and reports no click.
            for at in 0..self.layout.buttons().len() {
                let item = self.layout.buttons()[at];
                let Some(button) = paint.buttons().nth(item.index()) else {
                    continue;
                };
                let rect = screen_rect(item.rect(), min, s);
                let over = hovered(ui, rect);
                fill_rect(
                    &dl,
                    rect,
                    if button.enabled() && over {
                        rgba(style::WIDGET_HOT)
                    } else {
                        rgba(style::WIDGET)
                    },
                );
                border_rect(&dl, rect, rgba(style::BORDER), s);
                painter.text(
                    screen_point(
                        item.rect().x() + style::BUTTON_TEXT_DX,
                        item.rect().y() + style::BUTTON_TEXT_DY,
                        min,
                        s,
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
                if button.enabled() && over && clicked {
                    button_click = Some(item.index());
                }
            }
            if let (Some(footer), Some(place)) = (paint.footer(), self.layout.footer()) {
                let origin = place.origin();
                painter.text(
                    screen_point(origin[0], origin[1], min, s),
                    rgba(style::FG_DIM),
                    footer,
                    place.cells(),
                    false,
                );
            }
        }
        #[cfg(test)]
        self.finish_mirrors();
        if let Some(hit) = chrome_click {
            Some((hit, paint.generation()))
        } else {
            button_click.map(|index| (PaintFrameHit::Button(index), paint.generation()))
        }
    }

    fn sync_canvas_texture(
        &mut self,
        gpu: &mut dyn FrameGpu,
        raster: &CanvasRaster,
        ops: CanvasOps<'_>,
    ) {
        let reuse = self.last_ops.same_as(ops)
            && self
                .canvas_gpu
                .as_ref()
                .is_some_and(|c| c.w == raster.width() && c.h == raster.height());
        if reuse {
            return;
        }
        self.last_ops.store(ops);
        if self
            .canvas_gpu
            .as_ref()
            .is_some_and(|c| c.w != raster.width() || c.h != raster.height())
        {
            if let Some(old) = self.canvas_gpu.take() {
                gpu.unregister_texture(old.tex_id);
            }
        }
        if self.canvas_gpu.is_none() {
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("274 script canvas"),
                size: wgpu::Extent3d {
                    width: raster.width().max(1),
                    height: raster.height().max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let tex_id = gpu.register_texture(&view);
            self.canvas_gpu = Some(CanvasGpu {
                texture,
                tex_id,
                w: raster.width().max(1),
                h: raster.height().max(1),
            });
        }
        let cached = self.canvas_gpu.as_ref().expect("canvas texture");
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &cached.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            raster.rgba(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * raster.width().max(1)),
                rows_per_image: Some(raster.height().max(1)),
            },
            wgpu::Extent3d {
                width: raster.width().max(1),
                height: raster.height().max(1),
                depth_or_array_layers: 1,
            },
        );
        #[cfg(test)]
        {
            self.upload_calls = self.upload_calls.saturating_add(1);
        }
    }
}

impl Default for PaintOverlay {
    fn default() -> Self {
        Self::new()
    }
}
