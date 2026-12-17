//! The fleet card drop-down: the "Card:" combo, its open search
//! ([`CardSearch`]) and the entries it narrows — each bot's own card, the
//! focused bot's card, then every Browse card under its category in the
//! Browse window's category order.

use frontend_core::command::FleetCommand;
#[cfg(feature = "js")]
use std::path::PathBuf;

use dear_imgui_rs::{ImString, Ui};
use frontend_core::scripts::paths::resolve_category_order;
#[cfg(feature = "js")]
use frontend_core::scripts::CardSource;
use frontend_core::scripts::{BrowseCard, ScriptChoice};
use frontend_core::{
    contains_ci, FleetCard, OperatorCommand, Targets, FOCUSED_CARD_LABEL, OWN_CARD_LABEL,
};

use super::Site;
use crate::script_picker::display_category;
use crate::session::Session;

/// Stage `card` as the fleet card and commit it. Nothing else changes: no
/// Browse pick, no assignment, no profile form, no Start.
fn pick_card(session: &mut Session, card: FleetCard) {
    session.fleet_model.stage_card(card);
    session.submit(
        OperatorCommand::Fleet(FleetCommand::SetFleetCard),
        Targets::Application,
    );
}

/// "Card:" and its drop-down to the edge: the card the Start, Assign,
/// Assign & restart and Copy settings buttons use. Entries are each bot's
/// own card, the focused bot's card, then every Browse card under its
/// category in the Browse window's category order. While it is open a
/// search field narrows the entries. The search belongs to the site whose
/// drop-down is open: another toolbar on screen, whose drop-down is
/// closed, leaves it alone (else it would reset the search and refocus
/// the field every frame, and a click on an entry would be lost).
pub(crate) fn card_combo(ui: &Ui, session: &mut Session, site: Site) {
    ui.align_text_to_frame_padding();
    ui.text("Card:");
    ui.same_line();
    ui.set_next_item_width(-1.0);
    let combo = ui.begin_combo("##fleet-card", session.fleet_model.card_label());
    let Some(_open) = combo else {
        if session
            .fleet_card_filter
            .as_ref()
            .is_some_and(|(owner, _)| *owner == site)
        {
            session.fleet_card_filter = None;
        }
        return;
    };
    let mut search = match session.fleet_card_filter.take() {
        Some((owner, search)) if owner == site => search,
        _ => {
            ui.set_keyboard_focus_here();
            CardSearch::new()
        }
    };
    ui.set_next_item_width(-1.0);
    ui.input_text_imstr("##fleet-card-filter", &mut search.text)
        .hint("Filter cards")
        .build();
    ui.separator();
    search
        .menu
        .sync(&session.scripts, &session.ui.script_category_order);
    let picked = card_entries(ui, session, &search);
    session.fleet_card_filter = Some((site, search));
    if let Some(card) = picked {
        pick_card(session, card);
    }
}

/// The open card drop-down's search: the text its field edits in place and
/// the Browse cards it narrows, kept while the drop-down stays open and
/// dropped when it closes. A frame with the drop-down open edits, matches
/// and draws; it allocates nothing until the text, the Browse cards or the
/// category order change.
#[derive(Debug)]
pub(crate) struct CardSearch {
    /// The search text (an `ImString`: ImGui edits it in place).
    pub(crate) text: ImString,
    /// The Browse cards in the drop-down's order.
    menu: CardMenu,
}

impl CardSearch {
    fn new() -> Self {
        Self {
            text: ImString::with_capacity(32),
            menu: CardMenu::default(),
        }
    }
}

/// The Browse cards as the card drop-down lists them: the categories in the
/// Browse window's order and, for each card in Browse order, its category's
/// place in that order and its fleet card choice. It is built when the
/// drop-down opens and again only when a Browse card or the saved category
/// order changed, so an open drop-down's frame neither sorts the categories
/// nor builds a choice (a file card's choice reads its canonical path).
#[derive(Debug, Default)]
struct CardMenu {
    /// The saved category order `order` was resolved from.
    saved: Vec<String>,
    /// The categories of the Browse cards, in draw order.
    order: Vec<String>,
    /// One entry per Browse card, in Browse order.
    cards: Vec<CardEntry>,
}

/// One Browse card of a [`CardMenu`].
#[derive(Debug)]
struct CardEntry {
    /// The card's category, as its place in [`CardMenu::order`].
    slot: usize,
    /// Another card shows this card's name.
    shared_name: bool,
    /// The card as a fleet card choice.
    choice: ScriptChoice,
    #[cfg(feature = "js")]
    /// A loaded card's source, name and file: what its choice was built
    /// from (a compiled card's choice is its id).
    loaded: Option<(CardSource, String, PathBuf)>,
}

impl CardEntry {
    /// Whether `card` is still the card this entry was built from, under
    /// category `category` of the menu.
    fn describes(&self, card: BrowseCard<'_>, category: Option<&String>) -> bool {
        self.is_card(card)
            && category.is_some_and(|known| known == display_category(card.category()))
    }

    /// Whether `card` is the card this entry was built from.
    fn is_card(&self, card: BrowseCard<'_>) -> bool {
        #[cfg(feature = "luau")]
        if let Some(identity) = card.luau_identity() {
            return self.choice.loaded_card() == Some((card.source(), identity));
        }
        #[cfg(feature = "js")]
        {
            match (card.loaded(), &self.loaded) {
                (None, None) => {
                    card.compiled_id().is_some() && card.compiled_id() == self.choice.compiled_id()
                }
                (Some(loaded), Some((source, name, path))) => {
                    loaded.source() == *source && loaded.name() == name && loaded.path() == path
                }
                _ => false,
            }
        }
        #[cfg(not(feature = "js"))]
        {
            card.compiled_id()
                .is_some_and(|id| Some(id) == self.choice.compiled_id())
        }
    }
}

impl CardMenu {
    /// Build the menu again when a Browse card or `saved` (the Browse
    /// window's category order) changed since it was built.
    fn sync(&mut self, scripts: &frontend_core::Scripts, saved: &[String]) {
        if self.unchanged(scripts, saved) {
            return;
        }
        let present = present_categories(scripts);
        self.order = resolve_category_order(saved, &present);
        self.saved.clear();
        self.saved.extend_from_slice(saved);
        self.cards.clear();
        for (card, shared_name) in scripts.browse_cards_marked() {
            self.push_entry(card, shared_name);
        }
    }

    /// Whether the menu still describes `scripts` under the saved `order`.
    fn unchanged(&self, scripts: &frontend_core::Scripts, saved: &[String]) -> bool {
        self.saved == saved
            && scripts.browse_cards().count() == self.cards.len()
            && scripts
                .browse_cards_marked()
                .zip(&self.cards)
                .all(|((card, shared_name), entry)| {
                    entry.shared_name == shared_name
                        && entry.describes(card, self.order.get(entry.slot))
                })
    }

    /// One Browse card as a menu entry, appending its category to the order
    /// when the resolved order does not hold it.
    fn push_entry(&mut self, card: BrowseCard<'_>, shared_name: bool) {
        let category = display_category(card.category());
        let slot = match self.order.iter().position(|known| known == category) {
            Some(slot) => slot,
            None => {
                self.order.push(category.to_owned());
                self.order.len() - 1
            }
        };
        self.cards.push(CardEntry {
            slot,
            shared_name,
            choice: card.selection(),
            #[cfg(feature = "js")]
            loaded: card.loaded().map(|loaded| {
                (
                    loaded.source(),
                    loaded.name().to_owned(),
                    loaded.path().to_path_buf(),
                )
            }),
        });
    }
}

/// The categories the Browse cards hold, in first-seen order.
fn present_categories(scripts: &frontend_core::Scripts) -> Vec<String> {
    let mut present: Vec<String> = Vec::new();
    for card in scripts.browse_cards() {
        let category = display_category(card.category());
        if !present.iter().any(|known| known == category) {
            present.push(category.to_owned());
        }
    }
    present
}

/// The open card drop-down's entries that match `search`; the one picked.
fn card_entries(ui: &Ui, session: &Session, search: &CardSearch) -> Option<FleetCard> {
    let filter = search.text.to_str();
    let current = session.fleet_model.card();
    let matches = |text: &str| filter.is_empty() || contains_ci(text, filter);
    let mut picked = None;
    if matches(OWN_CARD_LABEL) && entry_row(ui, OWN_CARD_LABEL, current.is_own()) {
        picked = Some(FleetCard::OWN);
    }
    if matches(FOCUSED_CARD_LABEL) && entry_row(ui, FOCUSED_CARD_LABEL, current.is_focused()) {
        picked = Some(FleetCard::FOCUSED);
    }
    ui.separator();
    menu_entries(ui, session, search, current, &matches).or(picked)
}

/// One drop-down entry row: selected when it is the current choice, and it
/// takes the default focus while selected. Returns whether it was clicked.
fn entry_row(ui: &Ui, label: &str, selected: bool) -> bool {
    let clicked = ui.selectable_config(label).selected(selected).build();
    if selected {
        ui.set_item_default_focus();
    }
    clicked
}

/// The Browse-card entries of the open drop-down under their category
/// headings; the one picked, or `None` when nothing matched.
fn menu_entries(
    ui: &Ui,
    session: &Session,
    search: &CardSearch,
    current: &FleetCard,
    matches: &dyn Fn(&str) -> bool,
) -> Option<FleetCard> {
    let menu = &search.menu;
    let mut any = false;
    let mut picked = None;
    for (slot, category) in menu.order.iter().enumerate() {
        let mut heading = false;
        for (index, (card, card_entry)) in
            session.scripts.browse_cards().zip(&menu.cards).enumerate()
        {
            if card_entry.slot != slot || !matches(card.display_name()) {
                continue;
            }
            if !heading {
                heading = true;
                ui.text_disabled(category);
            }
            any = true;
            let _id = ui.push_id(index);
            let selected = current.pinned_card() == Some(&card_entry.choice);
            let label = card_label(card, card_entry.shared_name);
            if entry_row(ui, &label, selected) {
                picked = Some(FleetCard::pinned(card_entry.choice.duplicate()));
            }
        }
    }
    if !any {
        ui.text_disabled("no matching cards");
    }
    picked
}

/// An entry's label: two cards that show one name are told apart by
/// provenance.
fn card_label(card: BrowseCard<'_>, shared_name: bool) -> std::borrow::Cow<'_, str> {
    if shared_name {
        std::borrow::Cow::Owned(format!("{} · {}", card.display_name(), card.provenance()))
    } else {
        std::borrow::Cow::Borrowed(card.display_name())
    }
}

#[cfg(all(test, feature = "luau", feature = "neural-combat"))]
#[path = "cards_tests.rs"]
mod tests;
