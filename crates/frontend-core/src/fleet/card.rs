//! The fleet card the buttons use and the label it is shown with: the
//! card choice (own, focused, pinned), its label builders, and the card
//! label's rebuild cache.

/// The card the fleet buttons use (Start, Assign, Assign & restart and
/// Copy settings). Choosing one changes nothing else: no assignment, no
/// Browse pick, no profile form, no Start. [`Self::OWN`] (the default)
/// is each bot's own saved assignment (Start only; the writing actions
/// need a card), [`Self::FOCUSED`] the focused bot's card (its pending
/// Browse pick, else its assignment) followed as the focus moves, and
/// [`Self::pinned`] one card, fixed whatever the focus.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FleetCard(CardChoice);

/// What a [`FleetCard`] holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum CardChoice {
    #[default]
    Own,
    Focused,
    Pinned(crate::scripts::ScriptChoice),
}

impl FleetCard {
    /// Each bot's own saved assignment.
    pub const OWN: Self = Self(CardChoice::Own);
    /// The focused bot's card.
    pub const FOCUSED: Self = Self(CardChoice::Focused);

    /// One card, fixed whatever the focus.
    pub fn pinned(card: crate::scripts::ScriptChoice) -> Self {
        Self(CardChoice::Pinned(card))
    }

    /// Whether this is each bot's own card.
    pub fn is_own(&self) -> bool {
        matches!(self.0, CardChoice::Own)
    }

    /// Whether this follows the focused bot's card.
    pub fn is_focused(&self) -> bool {
        matches!(self.0, CardChoice::Focused)
    }

    /// The pinned card, when one is pinned.
    pub fn pinned_card(&self) -> Option<&crate::scripts::ScriptChoice> {
        match &self.0 {
            CardChoice::Pinned(card) => Some(card),
            CardChoice::Own | CardChoice::Focused => None,
        }
    }

    pub(crate) fn choice(&self) -> &CardChoice {
        &self.0
    }

    /// The same choice, copied.
    pub fn duplicate(&self) -> Self {
        Self(match &self.0 {
            CardChoice::Own => CardChoice::Own,
            CardChoice::Focused => CardChoice::Focused,
            CardChoice::Pinned(card) => CardChoice::Pinned(card.duplicate()),
        })
    }
}

/// The label text of [`FleetCard::OWN`].
pub const OWN_CARD_LABEL: &str = "Each bot's own card";
/// The label prefix of [`FleetCard::FOCUSED`].
pub const FOCUSED_CARD_LABEL: &str = "Focused bot's card";

/// The fleet card's label and the inputs it was built from.
#[derive(Debug, Default)]
pub(super) struct CardLabel {
    pub(super) text: String,
    /// (card kind, focused name, heading, pending) the text was built
    /// from; `None` forces a rebuild.
    pub(super) key: Option<(u8, String, String, bool)>,
}

impl CardLabel {
    pub(super) fn sync(
        &mut self,
        card: &FleetCard,
        focused: Option<&str>,
        heading: Option<&str>,
        pending: bool,
    ) {
        let kind = card_kind(card);
        let focused = focused.unwrap_or("");
        let heading_text = card_heading(card, heading);
        if let Some((k, f, h, p)) = &self.key {
            if *k == kind && f == focused && h == heading_text && *p == pending {
                return;
            }
        }
        self.text.clear();
        push_card_label(&mut self.text, card, heading, pending);
        set_card_label_key(&mut self.key, kind, focused, heading_text, pending);
    }
}

/// The card's kind tag in the label key.
fn card_kind(card: &FleetCard) -> u8 {
    match card.choice() {
        CardChoice::Own => 0,
        CardChoice::Focused => 1,
        CardChoice::Pinned(_) => 2,
    }
}

/// The heading the label shows: the pinned card's label, else the
/// focused bot's heading.
fn card_heading<'a>(card: &'a FleetCard, heading: Option<&'a str>) -> &'a str {
    match card.choice() {
        CardChoice::Pinned(choice) => choice.label(),
        _ => heading.unwrap_or(""),
    }
}

/// Rebuild the label text from the card, heading and pending flag.
fn push_card_label(text: &mut String, card: &FleetCard, heading: Option<&str>, pending: bool) {
    match card.choice() {
        CardChoice::Own => text.push_str(OWN_CARD_LABEL),
        CardChoice::Focused => {
            text.push_str(FOCUSED_CARD_LABEL);
            text.push_str(": ");
            text.push_str(heading.unwrap_or("none"));
            if pending {
                text.push_str(" (pending)");
            }
        }
        CardChoice::Pinned(choice) => text.push_str(choice.label()),
    }
}

/// Record the inputs the label text was built from.
fn set_card_label_key(
    key: &mut Option<(u8, String, String, bool)>,
    kind: u8,
    focused: &str,
    heading_text: &str,
    pending: bool,
) {
    match key {
        Some((k, f, h, p)) => {
            *k = kind;
            f.clear();
            f.push_str(focused);
            h.clear();
            h.push_str(heading_text);
            *p = pending;
        }
        None => *key = Some((kind, focused.to_owned(), heading_text.to_owned(), pending)),
    }
}
