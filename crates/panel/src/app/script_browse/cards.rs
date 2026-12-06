//! The Browse script card: one card's title/badge, JS status, description,
//! tags and detail rows, plus the multi-column card grid that lays them out.

use super::super::*;

/// The card child-window's measured geometry, shared by the title/badge and
/// description drawers.
struct CardLayout {
    inner: f32,
    row_h: f32,
    origin: [f32; 2],
    gap: f32,
}

/// How a card is presented: whether it is the selected card, and whether it
/// shares its display name with another card in the grid.
#[derive(Clone, Copy)]
struct CardFlags {
    selected: bool,
    shared_name: bool,
}

/// The card's title and kind badge, clipped to the card width. When the title
/// cannot share its line with the badge, the badge drops to a second row.
fn card_title_badge(
    ui: &Ui,
    card: BrowseCard<'_>,
    title_color: [f32; 4],
    badge: &str,
    layout: &CardLayout,
) {
    let badge_w = ui.calc_text_size(badge)[0];
    let title_w = title_clip_width(layout.inner, badge_w, layout.gap);
    let badges_below = title_w < scale_px(ui, 32.0);
    if badges_below {
        {
            let _clip = ui.push_clip_rect(
                layout.origin,
                [
                    layout.origin[0] + layout.inner,
                    layout.origin[1] + layout.row_h,
                ],
                true,
            );
            ui.text_colored(title_color, card.display_name());
        }
        let badge_origin = [layout.origin[0], layout.origin[1] + layout.row_h];
        ui.set_cursor_screen_pos(badge_origin);
        {
            let _clip = ui.push_clip_rect(
                badge_origin,
                [
                    badge_origin[0] + layout.inner,
                    badge_origin[1] + layout.row_h,
                ],
                true,
            );
            ui.text_disabled(badge);
        }
    } else {
        {
            let _clip = ui.push_clip_rect(
                layout.origin,
                [layout.origin[0] + title_w, layout.origin[1] + layout.row_h],
                true,
            );
            ui.text_colored(title_color, card.display_name());
        }
        let badge_origin = [layout.origin[0] + title_w + layout.gap, layout.origin[1]];
        ui.set_cursor_screen_pos(badge_origin);
        {
            let _clip = ui.push_clip_rect(
                badge_origin,
                [
                    layout.origin[0] + layout.inner,
                    layout.origin[1] + layout.row_h,
                ],
                true,
            );
            ui.text_disabled(badge);
        }
    }
}

/// The JS build's per-card transpile line and the load/verify status line.
#[cfg(feature = "js")]
fn card_status_lines(
    ui: &Ui,
    session: &Session,
    card: BrowseCard<'_>,
    status: &Option<frontend_core::scripts::CardStatus>,
) {
    if let Some(loaded) = card.loaded() {
        if let Some(front) = session.transpile_front() {
            if let Some(line) = card_transpile_label(
                Some(front),
                loaded.source(),
                &loaded.identity_id(),
                session.transpile_progress().0,
                session.transpile_progress().1,
            ) {
                let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
                ui.text_disabled(line);
            }
        }
        if let Some(status) = status {
            let color = if status.is_error() {
                ERROR
            } else if status.is_verified() {
                GREEN
            } else {
                WARN
            };
            let _color = ui.push_style_color(StyleColor::Text, color);
            ui.text_wrapped(status.line());
            if let Some(tip) = status.tooltip() {
                ui.set_item_tooltip(tip);
            }
            if let Some(detail) = status.detail() {
                ui.text_wrapped(detail);
            }
        }
    }
}

/// The card description: wrapped in place when it fits (or the card is
/// selected), otherwise in a short scrolling child.
fn card_description(ui: &Ui, card: BrowseCard<'_>, selected: bool, inner: f32) {
    if card.description().is_empty() {
        return;
    }
    let _wrap = ui.push_text_wrap_pos(0.0);
    let line_h = ui.text_line_height();
    let full = ui.calc_text_size_with_opts(card.description(), false, inner)[1];
    let h = card_desc_height(line_h, selected, full).max(1.0);
    if selected || h + 0.5 >= full {
        ui.text_wrapped(card.description());
    } else {
        ui.child_window("##desc")
            .size([inner, h])
            .flags(WindowFlags::NO_SCROLLBAR | WindowFlags::NO_SCROLL_WITH_MOUSE)
            .build(ui, || {
                ui.text_wrapped(card.description());
            });
    }
}

/// The card's tag line and, for the selected card, its detail rows — or, for
/// a card sharing its name with another, its provenance.
fn card_footer(ui: &Ui, card: BrowseCard<'_>, flags: CardFlags) {
    if let Some(tags) = card.tags().filter(|tags| !tags.is_empty()) {
        let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
        let _wrap = ui.push_text_wrap_pos(0.0);
        ui.text_wrapped(tags.join(", "));
    }
    // The selected card shows every detail row. A card sharing its name with another shows
    // where it came from, so the pair can be told apart. Capabilities are information only.
    if flags.selected {
        let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
        let _wrap = ui.push_text_wrap_pos(0.0);
        for line in card.details().lines() {
            ui.text_wrapped(&line);
        }
    } else if flags.shared_name {
        let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
        let _wrap = ui.push_text_wrap_pos(0.0);
        ui.text_wrapped(card.provenance());
    }
}

/// One card's child-window body: title/badge, JS status, description, tags and
/// details, laid out inside the card's clip.
fn card_body(ui: &Ui, session: &Session, card: BrowseCard<'_>, flags: CardFlags) {
    let layout = CardLayout {
        inner: ui.content_region_avail()[0].max(1.0),
        row_h: ui.text_line_height_with_spacing(),
        origin: ui.cursor_screen_pos(),
        gap: ui.clone_style().item_spacing()[0],
    };
    let badge = card_kind_source(card.kind(), card.source());
    #[cfg(feature = "js")]
    let status = card.status_with_details(flags.selected);
    #[cfg(feature = "js")]
    let title_color = if status.as_ref().is_some_and(|status| status.blocks_start()) {
        TEXT_DIM
    } else {
        ACCENT
    };
    #[cfg(not(feature = "js"))]
    let title_color = ACCENT;
    card_title_badge(ui, card, title_color, &badge, &layout);
    #[cfg(feature = "js")]
    card_status_lines(ui, session, card, &status);
    #[cfg(not(feature = "js"))]
    let _ = session;
    card_description(ui, card, flags.selected, layout.inner);
    card_footer(ui, card, flags);
}

fn browse_script_card(
    ui: &Ui,
    session: &Session,
    card: BrowseCard<'_>,
    shared_name: bool,
    w: f32,
) -> Option<ScriptChoice> {
    let selection = card.selection();
    let selected = session.script_sel.as_ref() == Some(&selection);
    let id = match card.compiled_id() {
        Some(id) => format!("##scard-compiled-{}", id.as_str()),
        None => format!("##scard-{}", card.identity_id()),
    };
    let _border = selected.then(|| ui.push_style_color(StyleColor::Border, ACCENT));
    let flags = CardFlags {
        selected,
        shared_name,
    };
    ui.child_window(&id)
        .size([w, 0.0])
        .border(true)
        .child_flags(ChildFlags::BORDERS | ChildFlags::AUTO_RESIZE_Y)
        .flags(WindowFlags::NO_SCROLLBAR)
        .build(ui, || card_body(ui, session, card, flags));
    let min = ui.item_rect_min();
    let max = ui.item_rect_max();
    card_rect_activated(CardMouse {
        hovering: ui.is_mouse_hovering_rect(min, max),
        released: ui.is_mouse_released(MouseButton::Left),
        dragging: ui.is_mouse_dragging_with_threshold(MouseButton::Left, scale_px(ui, 5.0)),
    })
    .then_some(selection)
}

pub(super) fn browse_card_grid(
    ui: &Ui,
    session: &Session,
    cards: &[&(BrowseCard<'_>, bool)],
) -> Option<ScriptChoice> {
    let avail = ui.content_region_avail()[0];
    let scale = ui_scale(ui);
    let cols = card_columns(avail / scale, CARD_MIN_W, CARD_GAP);
    let w = card_width(avail / scale, cols, CARD_GAP) * scale;
    let mut selected = None;
    for (i, (card, shared_name)) in cards.iter().map(|pair| (&pair.0, pair.1)).enumerate() {
        if i > 0 && i % cols != 0 {
            ui.same_line_with_spacing(0.0, scale_px(ui, CARD_GAP));
        }
        selected = browse_script_card(ui, session, *card, shared_name, w).or(selected);
    }
    selected
}
