//! Transport controls not yet emitted by the crossing-dialogue extractor.

use super::{same_option, GameSnapshot, TransportEdge, TransportKind, WorldTile};
use Label::{Exact, Prefix};

pub(super) enum Label {
    Exact(&'static str),
    Prefix(&'static str),
}

impl Label {
    fn matches(&self, text: &str) -> bool {
        match self {
            Exact(expected) => same_option(text, expected),
            Prefix(prefix) => text
                .trim()
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix)),
        }
    }
}

pub(super) fn matches_label(labels: &[Label], text: &str) -> bool {
    labels.iter().any(|label| label.matches(text))
}

// CONTENT: east_gate.rs2:4-15,34-40.
const GUIDOR_SEARCH: &[&str] = &[
    "Halt. I need to conduct a search on you.",
    "You may now pass.",
];

pub(in crate::traveller) fn search_page(edge: &TransportEdge, snapshot: &GameSnapshot) -> bool {
    edge.kind == TransportKind::Ladder
        && edge.loc_id == 2050
        && edge.option == 1
        && snapshot.chat_continue_component_id() != -1
        && GUIDOR_SEARCH
            .iter()
            .any(|text| api::snapshot::chat_page_matches(snapshot.chat_modal_texts(), text))
}

pub(in crate::traveller) struct DoorRule {
    ids: &'static [i32],
    pub(super) labels: &'static [Label],
    pub(super) fare: bool,
}

// CONTENT: border_gate.rs2:35, shantay_pass.rs2:88, wilderness_lever.rs2:8 (choice 3 disables future warnings).
const DOORS: &[DoorRule] = &[
    DoorRule {
        ids: &[2882, 2883],
        labels: &[Exact("Yes, ok")],
        fare: true,
    },
    DoorRule {
        ids: &[4031],
        labels: &[Exact("Yeah, that poster doesn't scare me!")],
        fare: false,
    },
    DoorRule {
        ids: &[1814],
        labels: &[Exact("Yes I'm brave")],
        fare: false,
    },
];

pub(in crate::traveller) fn door_rule(id: i32) -> Option<&'static DoorRule> {
    DOORS.iter().find(|rule| rule.ids.contains(&id))
}

pub(super) const FARE: &[Label] = &[
    Exact("Yes please"),
    Prefix("Yes please, I'd like to go"),
    Exact("Can you show me out of the village?"),
    Prefix("Yes, I'll buy a ticket for the ship"),
    Exact("Yes, I'm ready to go"),
    Exact("Yes, okay, I'm ready to go"),
];

pub(super) const NPC_RULES: &[&[Label]] = &[
    &[Exact("Can you take me on the glider?")],
    &[Exact("Can I journey on this ship?")],
    &[Exact("Search away, I have nothing to hide.")],
    &[Exact("Ok.")],
    FARE,
];

pub(super) const SPIRIT_DESTINATIONS: &str = "Where can I go?";
pub(super) const SHANKS_NPC_ID: i32 = 518;
pub(super) const SHANKS_PAGE: [&str; 3] = [
    "Khazard Port please.",
    "Port Sarim please.",
    "Nowhere just at the moment thanks.",
];
pub(super) const SHANKS_DESTINATIONS: [WorldTile; 2] =
    [WorldTile::new(2680, 3150, 0), WorldTile::new(3047, 3235, 0)];

// CONTENT: gnome_glider.rs2:1-5,125; interface.pack:803,825-829.
pub(in crate::traveller) const GLIDER_MAP_ROOT: i32 = 802;
pub(super) const GLIDER_DEST_BUTTONS: &[(WorldTile, i32)] = &[
    (WorldTile::new(2971, 2969, 0), 824),
    (WorldTile::new(2465, 3501, 3), 825),
    (WorldTile::new(2850, 3497, 0), 826),
    (WorldTile::new(3320, 3430, 0), 827),
    (WorldTile::new(3284, 3211, 0), 828),
];
