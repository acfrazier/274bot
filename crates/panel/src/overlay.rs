//! Queue-card overlay for the Game Image.
//!
//! The armed route's remaining tiles are painted by the client's 3D renderer
//! and on the pack map, so this overlay draws only the queue card belonging
//! to the bot shown in each Image. The place itself comes from the shared
//! fleet row ([`QueuePlace`]), and so does the head's reason for waiting;
//! only the rs2b0t card copy lives here.

use std::collections::HashMap;
use std::time::Instant;

use dear_imgui_rs::Ui;
use frontend_core::QueuePlace;

use crate::theme::{scale_px, ACCENT};

/// Fixed card title, matching rs2b0t.
const QUEUE_CARD_TITLE: &str = "AUTO-LOGIN QUEUE";

/// Amber queue-card lines for one slot's FIFO place: title, `k of n`,
/// bots ahead, and at the head the host's reason for waiting (`wait`,
/// from [`QueuePlace::write_wait`]). Empty when the slot is not queued, so
/// the card disappears the moment the grant lands (`logging in…`).
fn queue_card_lines(queue: Option<QueuePlace>, wait: &str) -> Vec<String> {
    let Some(place) = queue else {
        return Vec::new();
    };
    let ahead = match place.ahead() {
        1 => "1 bot in front".to_string(),
        n => format!("{n} bots in front"),
    };
    let mut lines = vec![QUEUE_CARD_TITLE.to_string(), place.to_string(), ahead];
    if !wait.is_empty() {
        lines.push(wait.to_string());
    }
    lines
}

/// Horizontal/vertical pad inside the queue card border (equal L/R and T/B).
const QUEUE_CARD_PAD: f32 = 8.0;
/// Inset of the card's outer border from the Image top-left.
const QUEUE_CARD_OUTER: f32 = 8.0;
/// Extra leading between measured lines (on top of the active font size).
const QUEUE_CARD_LINE_GAP: f32 = 2.0;

/// Measured content bounds for the queue card at the active font/UI scale.
/// Returns `(content_w, line_h, box_w, box_h)`. Empty `lines` yields zeros.
fn queue_card_metrics(ui: &Ui, lines: &[String]) -> (f32, f32, f32, f32) {
    if lines.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let font = ui.current_font();
    let font_sz = ui.current_font_size().max(1.0);
    let mut content_w = 0.0_f32;
    let mut line_h = font_sz;
    for line in lines {
        let sz = font.calc_text_size(font_sz, f32::MAX, 0.0, line);
        content_w = content_w.max(sz[0]);
        line_h = line_h.max(sz[1].max(font_sz));
    }
    line_h += scale_px(ui, QUEUE_CARD_LINE_GAP);
    let content_h = line_h * lines.len() as f32;
    let box_w = content_w + scale_px(ui, QUEUE_CARD_PAD * 2.0);
    let box_h = content_h + scale_px(ui, QUEUE_CARD_PAD * 2.0);
    (content_w, line_h, box_w, box_h)
}

/// Draw the queue card as a dark amber-bordered block over the Image.
/// `min` is the Image's top-left corner. Width/height come from the active
/// font measurement so left and right padding stay equal.
fn draw_queue_card(ui: &Ui, min: [f32; 2], lines: &[String]) {
    let (_content_w, line_h, box_w, box_h) = queue_card_metrics(ui, lines);
    let outer = scale_px(ui, QUEUE_CARD_OUTER);
    let pad = scale_px(ui, QUEUE_CARD_PAD);
    let box_min = [(min[0] + outer).round(), (min[1] + outer).round()];
    let box_max = [(box_min[0] + box_w).round(), (box_min[1] + box_h).round()];
    let text_origin = [box_min[0] + pad, box_min[1] + pad];
    let dl = ui.get_window_draw_list();
    dl.add_rect(box_min, box_max, [0.0, 0.0, 0.0, 0.6])
        .filled(true)
        .build();
    dl.add_rect(box_min, box_max, ACCENT)
        .thickness(scale_px(ui, 1.0))
        .build();
    for (i, line) in lines.iter().enumerate() {
        dl.add_text(
            [
                (text_origin[0]).round(),
                (text_origin[1] + i as f32 * line_h).round(),
            ],
            ACCENT,
            line,
        );
    }
}

/// One Image's queue card. Its text is cached on the FIFO place and the
/// head's wait text (whose countdown changes once a second), so steady
/// frames reuse it and only a change rebuilds it. The card must appear
/// immediately on enqueue, so this is not a timer.
#[derive(Default)]
struct QueueCard {
    queue: Option<QueuePlace>,
    wait: String,
    wait_scratch: String,
    lines: Vec<String>,
}

impl QueueCard {
    /// Bring the card up to `queue` at `now`; `true` when its lines were
    /// rebuilt.
    fn update(&mut self, queue: Option<QueuePlace>, now: Instant) -> bool {
        self.wait_scratch.clear();
        if let Some(place) = queue {
            place.write_wait(&mut self.wait_scratch, now);
        }
        if queue == self.queue && self.wait_scratch == self.wait {
            return false;
        }
        self.queue = queue;
        std::mem::swap(&mut self.wait, &mut self.wait_scratch);
        self.lines = queue_card_lines(queue, &self.wait);
        true
    }

    /// No-op when the bot is not queued, so the card disappears the moment
    /// the grant lands.
    fn draw(&self, ui: &Ui, min: [f32; 2]) {
        if !self.lines.is_empty() {
            draw_queue_card(ui, min, &self.lines);
        }
    }
}

/// Queue cards over the Grid's Images: one cached card per queued bot whose
/// Image the Grid draws. A card goes when its bot leaves the queue, and at
/// the end of a Grid frame that did not draw it (the bot was removed, its
/// preview closed); leaving Grid drops them all.
#[derive(Default)]
pub struct QueueCards {
    cards: HashMap<String, GridCard>,
}

#[derive(Default)]
struct GridCard {
    card: QueueCard,
    /// Drawn since the last [`QueueCards::end_frame`].
    drawn: bool,
}

impl QueueCards {
    /// Draw `name`'s queue card over its Image (`min` is the Image's
    /// top-left corner).
    pub fn frame(&mut self, ui: &Ui, name: &str, queue: Option<QueuePlace>, min: [f32; 2]) {
        if let Some(card) = self.update(name, queue, Instant::now()) {
            card.draw(ui, min);
        }
    }

    /// End of a Grid frame: drop the cards it did not draw.
    pub fn end_frame(&mut self) {
        self.cards.retain(|_, grid| std::mem::take(&mut grid.drawn));
    }

    /// Drop every card (the Grid is not shown).
    pub fn clear(&mut self) {
        self.cards.clear();
    }

    /// `name`'s card brought up to `queue`, or `None` (and no card kept)
    /// when it is not queued.
    fn update(
        &mut self,
        name: &str,
        queue: Option<QueuePlace>,
        now: Instant,
    ) -> Option<&QueueCard> {
        if queue.is_none() {
            self.cards.remove(name);
            return None;
        }
        if !self.cards.contains_key(name) {
            self.cards.insert(name.to_owned(), GridCard::default());
        }
        let grid = self.cards.get_mut(name).expect("inserted above");
        grid.drawn = true;
        grid.card.update(queue, now);
        Some(&grid.card)
    }
}

/// Cached queue-card state for the bot shown by this overlay.
pub struct PathOverlay {
    card: QueueCard,
}

impl PathOverlay {
    pub fn new() -> Self {
        Self {
            card: QueueCard::default(),
        }
    }

    /// Always empty: the path polyline is gone — the client paints the
    /// route in 3D and the pack map shows the tiles.
    pub fn points(&self) -> &[[f32; 2]] {
        &[]
    }

    /// Draw the displayed bot's queue card over the Image. `min` is the
    /// Image widget's top-left corner; `size` is unused now that the
    /// polyline is gone.
    pub fn frame(&mut self, ui: &Ui, queue: Option<QueuePlace>, min: [f32; 2], _size: [f32; 2]) {
        self.card.update(queue, Instant::now());
        self.card.draw(ui, min);
    }
}

impl Default for PathOverlay {
    fn default() -> Self {
        Self::new()
    }
}
