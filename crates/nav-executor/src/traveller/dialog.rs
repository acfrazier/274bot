use super::*;

mod teleport;
pub(super) use teleport::*;

/// The default 1-based chat choice used by one-option NPC rides and by
/// jewellery/spirit hops when no packed sibling can identify a destination.
/// NPC fare pages do not blindly use this fallback: [`npc_hop_dialog_choice`]
/// recognizes the content's affirmative branch and returns `None` for an
/// unknown page so a new option cannot silently select Crandor or another
/// destination.
pub(super) const NPC_RIDE_CHOICE: i32 = 1;

/// Captain Shanks' two packed Boat edges share one NPC tile. Unlike a fare
/// page, his final page names both destinations; keep the route-specific
/// identity here so following Port Sarim cannot accidentally answer the
/// first Khazard option.
const SHANKS_NPC_ID: i32 = 518;
const SHANKS_KHAZARD_DEST: WorldTile = WorldTile {
    x: 2680,
    z: 3150,
    level: 0,
};
const SHANKS_PORT_SARIM_DEST: WorldTile = WorldTile {
    x: 3047,
    z: 3235,
    level: 0,
};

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

/// Joined chat option texts: a new dest-list page is a different key
/// than the spirit-tree "Where can I go?" gate that opened it.
pub(super) fn chat_page_key(snapshot: &GameSnapshot) -> String {
    snapshot
        .chat_options()
        .iter()
        .map(|o| o.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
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
        return door_hop_dialog_choice(edge.loc_id, chat_options);
    }
    Some(dest_dialog_choice(leg, teleports, packed))
}

/// Content-driven Door chat: the Al Kharid border-guard pay option, the
/// Shantay first-crossing disclaimer and the Ardougne lever's Wilderness
/// warning. Unknown or duplicate labels fail closed — choice 1 on the toll
/// page is "walk around", not pay.
pub(super) fn door_hop_dialog_choice(
    loc_id: i32,
    chat_options: &[api::snapshot::ChatOptionView],
) -> Option<i32> {
    let matchers: &[fn(&str) -> bool] = if loc_id == SHANTAY_HENGE_LOC_ID {
        &[is_shantay_disclaimer_choice]
    } else if loc_id == AL_KHARID_TOLL_LEFT_LOC_ID || loc_id == AL_KHARID_TOLL_RIGHT_LOC_ID {
        &[is_alkharid_pay_choice]
    } else if loc_id == ARDOUGNE_WILDERNESS_LEVER_LOC_ID {
        &[is_wilderness_lever_warning_choice]
    } else {
        return None;
    };
    for matcher in matchers {
        match unique_option_choice(chat_options, *matcher) {
            Err(()) => return None,
            Ok(Some(choice)) => return Some(choice),
            Ok(None) => {}
        }
    }
    None
}

/// Select the affirmative branch of a packed NPC-backed transport dialog.
///
/// These labels are the actual 289 content branches:
/// * sailors and cart/Elkoy fares use a "Yes please" answer;
/// * Entrana monks use one of the explicit "ready to go" answers;
/// * customs first asks to journey, then asks to search, then asks "Ok.";
/// * a glider pilot asks "Can you take me on the glider?";
/// * Captain Shanks' final page names Khazard and Port Sarim. Its target is
///   selected only when the matching two-edge Boat family is present in the
///   packed graph; an incomplete family fails closed.
///
/// The returned number is the live modal's 1-based option position, not the
/// script's `switch_int` value.
pub(super) fn npc_hop_dialog_choice(
    edge: &TransportEdge,
    packed: Option<GraphView<'_>>,
    chat_options: &[api::snapshot::ChatOptionView],
) -> Option<i32> {
    if is_shanks_destination_page(chat_options) {
        return shanks_destination_choice(edge, packed, chat_options);
    }
    for matcher in [
        is_glider_ride_choice as fn(&str) -> bool,
        is_customs_journey_choice,
        is_customs_search_choice,
        is_customs_ok_choice,
        is_affirmative_ride_choice,
    ] {
        match unique_option_choice(chat_options, matcher) {
            Err(()) => return None,
            Ok(Some(choice)) => return Some(choice),
            Ok(None) => {}
        }
    }
    None
}

fn is_shanks_destination_page(chat_options: &[api::snapshot::ChatOptionView]) -> bool {
    chat_options.len() == 3
        && option_eq(&chat_options[0].text, "Khazard Port please.")
        && option_eq(&chat_options[1].text, "Port Sarim please.")
        && option_eq(&chat_options[2].text, "Nowhere just at the moment thanks.")
}

fn shanks_destination_choice(
    edge: &TransportEdge,
    packed: Option<GraphView<'_>>,
    chat_options: &[api::snapshot::ChatOptionView],
) -> Option<i32> {
    if edge.kind != TransportKind::Boat || edge.loc_id != SHANKS_NPC_ID {
        return None;
    }
    let expected_position = match edge.to {
        SHANKS_KHAZARD_DEST => 0,
        SHANKS_PORT_SARIM_DEST => 1,
        _ => return None,
    };
    let list = packed?;
    let mut sibling_count = 0;
    let mut target_position = None;
    for sibling in list.iter().filter(|sibling| {
        sibling.kind() == TransportKind::Boat
            && sibling.loc_id() == SHANKS_NPC_ID
            && sibling.at() == edge.at
    }) {
        if sibling.to() == edge.to {
            if target_position.is_some() {
                return None;
            }
            target_position = Some(sibling_count);
        }
        sibling_count += 1;
    }
    if sibling_count != 2 || target_position != Some(expected_position) {
        return None;
    }
    let choice = expected_position + 1;
    (choice <= chat_options.len()).then_some(choice as i32)
}

fn unique_option_choice(
    chat_options: &[api::snapshot::ChatOptionView],
    matcher: fn(&str) -> bool,
) -> Result<Option<i32>, ()> {
    let mut found = None;
    for (index, option) in chat_options.iter().enumerate() {
        if matcher(option.text.trim()) {
            let choice = index as i32 + 1;
            if found.is_some() {
                return Err(());
            }
            found = Some(choice);
        }
    }
    Ok(found)
}

fn option_eq(text: &str, expected: &str) -> bool {
    text.trim()
        .trim_end_matches('.')
        .eq_ignore_ascii_case(expected.trim_end_matches('.'))
}

fn option_starts_with(text: &str, prefix: &str) -> bool {
    text.trim()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_glider_ride_choice(text: &str) -> bool {
    option_eq(text, "Can you take me on the glider?")
}

fn is_customs_journey_choice(text: &str) -> bool {
    option_eq(text, "Can I journey on this ship?")
}

fn is_customs_search_choice(text: &str) -> bool {
    option_eq(text, "Search away, I have nothing to hide.")
}

fn is_customs_ok_choice(text: &str) -> bool {
    option_eq(text, "Ok.")
}

fn is_affirmative_ride_choice(text: &str) -> bool {
    option_eq(text, "Yes please")
        || option_starts_with(text, "Yes please, I'd like to go")
        || option_eq(text, "Can you show me out of the village?")
        || option_starts_with(text, "Yes, I'll buy a ticket for the ship")
        || option_eq(text, "Yes, I'm ready to go")
        || option_eq(text, "Yes, okay, I'm ready to go")
}

/// `border_gate.rs2` `~p_choice3(..., "Yes, ok.", 3)`: the only branch that
/// pays and calls `@pass_toll_gate`. The first option walks around.
fn is_alkharid_pay_choice(text: &str) -> bool {
    option_eq(text, "Yes, ok")
}

/// `shantay_pass.rs2` first-crossing `~p_choice2_header(..., "Go into Desert?")`.
fn is_shantay_disclaimer_choice(text: &str) -> bool {
    option_eq(text, "Yeah, that poster doesn't scare me!")
}

/// `wilderness_lever.rs2` `[oploc1,wildinlever]` warning
/// `~p_choice3_header("Yes I'm brave.", 1, ..., "Yes please, don't show this
/// message again.", 3, ...)`. Both 1 and 3 pull the lever; 3 also sets the
/// permanent `%warning_wilderness_teleport_lever`, an account setting a walk
/// must not change, so the walk answers 1.
fn is_wilderness_lever_warning_choice(text: &str) -> bool {
    option_eq(text, "Yes I'm brave")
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
        is_alkharid_pay_choice(text)
    } else {
        npc_backed(edge) && is_affirmative_ride_choice(text)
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
        .position(|option| option_eq(&option.text, "Where can I go?"))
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

/// `glidermap` (interface.pack 802): dest IF_BUTTON children of
/// `if_openmain(glidermap)` in `gnome_glider.rs2`.
pub(super) const GLIDER_MAP_ROOT: i32 = 802;

/// Packed glider `to` → `glidermap:com_21`..=`com_25` (interface.pack
/// 824..=828). Pad tiles match `GLIDER_PADS` / `GLIDER_HUB` in transport.rs.
pub(super) const GLIDER_DEST_BUTTONS: &[(WorldTile, i32)] = &[
    (
        WorldTile {
            x: 2971,
            z: 2969,
            level: 0,
        },
        824,
    ),
    (
        WorldTile {
            x: 2465,
            z: 3501,
            level: 3,
        },
        825,
    ),
    (
        WorldTile {
            x: 2850,
            z: 3497,
            level: 0,
        },
        826,
    ),
    (
        WorldTile {
            x: 3320,
            z: 3430,
            level: 0,
        },
        827,
    ),
    (
        WorldTile {
            x: 3284,
            z: 3211,
            level: 0,
        },
        828,
    ),
];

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
