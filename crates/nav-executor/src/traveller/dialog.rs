use super::*;

mod teleport;
pub(super) use teleport::*;

mod fallback;
use fallback::*;
pub(super) use fallback::{door_rule, search_page, GLIDER_MAP_ROOT};

pub(super) const NPC_RIDE_CHOICE: i32 = 1;

/// The dialog choice a jewellery rub hop answers: the 1-based index of the
/// edge's `to` among the packed same-`loc_id` rub edges — the
/// `switch_int($choice)` case order the bake emitted (the dueling ring's
/// only sibling answers 1). Jewellery hops without a teleport list fall back
/// to the modal's first choice. Spirit-tree dest pages use the same rule
/// among same-`loc_id`/`at` packed siblings.
pub(super) fn dest_dialog_choice(
    leg: &Leg,
    teleports: Option<GraphView<'_>>,
    packed: Option<GraphView<'_>>,
) -> i32 {
    let Leg::Transport { edge } = leg else {
        return NPC_RIDE_CHOICE;
    };
    let siblings = match edge.kind {
        TransportKind::Teleport if edge.loc_id > 0 => teleports,
        TransportKind::SpiritTree => packed,
        _ => return NPC_RIDE_CHOICE,
    };
    let Some(list) = siblings else {
        return NPC_RIDE_CHOICE;
    };
    list.iter()
        .filter(|e| e.kind() == edge.kind && e.loc_id() == edge.loc_id)
        .filter(|e| edge.kind != TransportKind::SpiritTree || e.at() == edge.at)
        .position(|e| e.to() == edge.to)
        .map(|i| i as i32 + 1)
        .unwrap_or(NPC_RIDE_CHOICE)
}

/// A page identity borrowed from the live snapshot, compared against the
/// stored `dialog_page` string without materializing the joined key.
#[derive(Clone, Copy)]
pub(super) enum PageKeyRef<'a> {
    Chat(&'a [api::snapshot::ChatOptionView]),
    Glider(i32),
}

impl<'a> PageKeyRef<'a> {
    pub(super) fn matches(self, stored: &str) -> bool {
        match self {
            Self::Chat(options) => {
                let mut cursor = 0;
                for (index, option) in options.iter().enumerate() {
                    if index > 0 {
                        if !stored[cursor..].starts_with('\n') {
                            return false;
                        }
                        cursor += 1;
                    }
                    if !stored[cursor..].starts_with(option.text.as_str()) {
                        return false;
                    }
                    cursor += option.text.len();
                }
                cursor == stored.len()
            }
            Self::Glider(com) => stored == format!("if:{com}").as_str(),
        }
    }

    pub(super) fn materialize(self) -> String {
        match self {
            Self::Chat(options) => options
                .iter()
                .map(|o| o.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            Self::Glider(com) => format!("if:{com}"),
        }
    }
}

/// The chat choice this hop presses on the current option page.
///
/// Jewellery destinations retain their packed sibling-index behavior. Adult
/// spirit trees (`spirit_tree.rs2` ent / stronghold_ent) put "No thanks, old
/// tree." first on a 2-option page; dest-index 1 there silently drops the
/// hop. The 2-option page answers 2 ("Where can I go?"); the 3-option dest
/// list then uses packed sibling order. The young tree (loc 1317) is a single
/// "Yes please." / "No thank you." — choice 1 rides.
///
/// NPC-backed rides are content-driven: the recognized affirmative option is
/// selected even when Dragon Slayer inserts Crandor before the normal fare.
/// An unrecognized NPC page returns `None` rather than guessing a destination.
/// Dialogue Door hops (Al Kharid toll, Shantay disclaimer) use the same
/// fail-closed content labels.
pub(super) fn hop_dialog_choice(
    leg: &Leg,
    teleports: Option<GraphView<'_>>,
    packed: Option<GraphView<'_>>,
    chat_options: &[api::snapshot::ChatOptionView],
) -> Option<i32> {
    let Leg::Transport { edge } = leg else {
        return Some(NPC_RIDE_CHOICE);
    };
    if edge.kind == TransportKind::SpiritTree {
        return Some(spirit_tree_choice(leg, edge, packed, chat_options));
    }
    if npc_backed(edge) {
        return npc_hop_dialog_choice(edge, packed, chat_options);
    }
    if edge.kind == TransportKind::Door {
        return unique_choice(chat_options, door_rule(edge.loc_id)?.labels);
    }
    Some(dest_dialog_choice(leg, teleports, packed))
}

fn npc_hop_dialog_choice(
    edge: &TransportEdge,
    packed: Option<GraphView<'_>>,
    chat_options: &[api::snapshot::ChatOptionView],
) -> Option<i32> {
    if chat_options.len() == SHANKS_PAGE.len()
        && chat_options
            .iter()
            .zip(SHANKS_PAGE)
            .all(|(option, label)| same_option(&option.text, label))
    {
        return shanks_destination_choice(edge, packed);
    }
    for labels in NPC_RULES {
        if chat_options
            .iter()
            .any(|option| matches_label(labels, &option.text))
        {
            return unique_choice(chat_options, labels);
        }
    }
    None
}

fn shanks_destination_choice(edge: &TransportEdge, packed: Option<GraphView<'_>>) -> Option<i32> {
    if edge.kind != TransportKind::Boat || edge.loc_id != SHANKS_NPC_ID {
        return None;
    }
    let siblings = packed?.iter().filter(|sibling| {
        sibling.kind() == edge.kind && sibling.loc_id() == edge.loc_id && sibling.at() == edge.at
    });
    if !siblings.map(|sibling| sibling.to()).eq(SHANKS_DESTINATIONS) {
        return None;
    }
    SHANKS_DESTINATIONS
        .iter()
        .position(|&to| to == edge.to)
        .map(|index| index as i32 + 1)
}

fn unique_choice(options: &[api::snapshot::ChatOptionView], labels: &[Label]) -> Option<i32> {
    let mut matches = options
        .iter()
        .enumerate()
        .filter(|(_, option)| matches_label(labels, &option.text));
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index as i32 + 1)
}

/// Check the live inventory before an affirmative fare answer. Routing
/// proved supply at plan time; a previous hop or an intervening action may
/// have spent it before this page opens.
pub(super) fn door_hop_choice_blocked(
    edge: &TransportEdge,
    snapshot: &GameSnapshot,
    choice: i32,
) -> Option<BlockedWhy> {
    let index = usize::try_from(choice.checked_sub(1)?).ok()?;
    let text = snapshot.chat_options().get(index)?.text.as_str();
    let pays = if edge.kind == TransportKind::Door {
        door_rule(edge.loc_id).is_some_and(|rule| rule.fare)
    } else {
        npc_backed(edge) && matches_label(FARE, text)
    };
    if !pays {
        return None;
    }
    for &(id, packed_count) in &edge.consumed_req {
        let carried = snapshot.inv_count(id);
        let count = edge.consumption_count(id, packed_count, carried);
        if carried < count {
            return Some(BlockedWhy::FareUnavailable {
                loc_id: edge.loc_id,
                count,
                item_id: id,
                carried,
            });
        }
    }
    None
}

pub(super) fn spirit_tree_choice(
    leg: &Leg,
    edge: &TransportEdge,
    packed: Option<GraphView<'_>>,
    chat_options: &[api::snapshot::ChatOptionView],
) -> i32 {
    if let Some(index) = chat_options
        .iter()
        .position(|option| same_option(&option.text, SPIRIT_DESTINATIONS))
    {
        return index as i32 + 1;
    }
    if spirit_tree_dest_count(edge, packed) == 1 && chat_options.len() == 2 {
        return NPC_RIDE_CHOICE;
    }
    dest_dialog_choice(leg, None, packed)
}

pub(super) fn spirit_tree_dest_count(edge: &TransportEdge, packed: Option<GraphView<'_>>) -> usize {
    let Some(list) = packed else {
        return 0;
    };
    let mut dests: Vec<WorldTile> = Vec::new();
    for e in list.iter() {
        if e.kind() == TransportKind::SpiritTree
            && e.loc_id() == edge.loc_id
            && !dests.contains(&e.to())
        {
            dests.push(e.to());
        }
    }
    dests.len()
}

/// The glidermap dest button for a Glider hop's `to`, if that landing is
/// one of the five Gnome Air pads. Other kinds (boat `ship_journey`) have
/// no dest IF_BUTTON.
pub(super) fn dest_map_component(edge: &TransportEdge) -> Option<i32> {
    if edge.kind != TransportKind::Glider {
        return None;
    }
    GLIDER_DEST_BUTTONS
        .iter()
        .find(|(to, _)| *to == edge.to)
        .map(|(_, id)| *id)
}
