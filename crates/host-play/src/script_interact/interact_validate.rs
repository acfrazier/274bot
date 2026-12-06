use super::super::script_nav::CompatWalkBot;
use super::super::{NavBot, ScriptRouteExclusions};
use api::snapshot::{GameSnapshot, WorldTile};
use std::collections::HashMap;
use std::sync::Arc;

/// The host's fail-closed accept gate for a clue duel `DuelAccept`: the
/// slot's own selected duel `controls`, the exact screen, no stake on
/// either side, obstacles-only rules, and the partner named on the offer
/// screen (`offer_partner` holds it, per slot, until the confirm).
pub(crate) fn validated_duel_accept(
    snapshot: &GameSnapshot,
    controls: &api::game_data::DuelControls,
    offer_partner: &mut Option<String>,
    screen: &str,
    partner: &str,
    rules: i32,
) -> Option<i32> {
    let (root, mine, theirs, accept) = match screen {
        "offer" => (
            controls.select_modal,
            controls.select_mine,
            controls.select_theirs,
            controls.select_accept,
        ),
        "confirm" => (
            controls.confirm_modal,
            controls.confirm_mine,
            controls.confirm_theirs,
            controls.confirm_accept,
        ),
        _ => return None,
    };
    if rules != 1024
        || snapshot.modals().main != root
        || !duel_boxes_match_screen(snapshot, screen, mine, theirs)
        || snapshot
            .varps()
            .iter()
            .find(|varp| varp.index == controls.options_varp)
            .map(|varp| varp.value)
            != Some(rules)
    {
        return None;
    }
    let expected = script::duel_name(partner);
    if screen == "offer" {
        let actual = snapshot
            .widgets()
            .iter()
            .find(|widget| widget.component_id == controls.select_partner)
            .and_then(|widget| widget.text.as_deref())
            .and_then(script::duel_partner_name)
            .map(|name| script::duel_name(&name));
        if actual.as_deref() != Some(expected.as_str()) {
            return None;
        }
        *offer_partner = Some(expected);
    } else if offer_partner.as_deref() != Some(expected.as_str()) {
        return None;
    }
    Some(accept)
}

/// Whether the two item boxes of a duel screen show what the screen requires:
/// empty on the offer screen, and never filled.
fn duel_boxes_match_screen(snapshot: &GameSnapshot, screen: &str, mine: i32, theirs: i32) -> bool {
    let mine_empty = duel_box_empty(snapshot, mine);
    let theirs_empty = duel_box_empty(snapshot, theirs);
    !(screen == "offer" && (mine_empty != Some(true) || theirs_empty != Some(true)))
        && mine_empty != Some(false)
        && theirs_empty != Some(false)
}

/// Whether the widget `component_id` is an item box with no items, or `None`
/// when no such box is on screen.
fn duel_box_empty(snapshot: &GameSnapshot, component_id: i32) -> Option<bool> {
    snapshot
        .widgets()
        .iter()
        .find(|widget| widget.component_id == component_id && widget.type_ == 2)
        .map(|widget| widget.items.is_empty())
}

pub(super) fn route_exclusions(
    avoid: Vec<script::interact::InspectAvoidWire>,
    cross: Vec<String>,
) -> ScriptRouteExclusions {
    ScriptRouteExclusions {
        avoid_wire: avoid,
        cross: cross.into_iter().map(Arc::<str>::from).collect(),
        ..ScriptRouteExclusions::default()
    }
}

/// Preserve a live compat owner until the replacement is accepted. The host
/// publishes one outer terminal before it releases that owner's seat.
pub(crate) fn retire_logical_walk(
    slot: Option<&mut script::SlotScript>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request_id: Option<u64>,
    end: script::native::WalkEnd,
) -> bool {
    if request_id == Some(0) {
        return false;
    }
    let mut navs = navs.lock().expect("navs mutex poisoned");
    let Some(bot) = navs.get_mut(name) else {
        return false;
    };
    let compat_id = match request_id {
        Some(request_id) => bot
            .compat_walk_request_id()
            .filter(|live| *live == request_id),
        None => bot.compat_walk_request_id(),
    };
    match compat_id {
        Some(compat_id) => retire_compat_walk_terminal(bot, slot, compat_id, end),
        None => retire_native_walk(bot, request_id, end),
    }
}

/// Retire compat walk `request_id`: the slot's inner terminal, when it has one,
/// becomes the single outer terminal; otherwise the outer walk ends with `end`.
fn retire_compat_walk_terminal(
    bot: &mut NavBot,
    slot: Option<&mut script::SlotScript>,
    request_id: u64,
    end: script::native::WalkEnd,
) -> bool {
    let Some(slot) = slot else {
        return false;
    };
    slot.abort_compat_walk(request_id);
    if let Some((run, terminal_request_id, result)) = slot.take_compat_walk_terminal() {
        if terminal_request_id.get() != request_id || bot.compat_walk_run() != Some(run) {
            return false;
        }
        let (terminal_end, detail) = match result {
            Ok(receipt) => {
                let detail = receipt.failure_detail();
                (receipt.end, detail)
            }
            Err(error) => action_error_terminal(&error),
        };
        if !bot.complete_compat_walk(request_id, terminal_end, detail) {
            return false;
        }
        slot.finish_compat_walk(request_id);
        return true;
    }
    if !bot.complete_compat_walk(request_id, end, None) {
        return false;
    }
    slot.finish_compat_walk(request_id);
    true
}

/// The terminal and detail of a compat walk that ended in an action error.
fn action_error_terminal(
    error: &script::native::ActionError,
) -> (script::native::WalkEnd, Option<Arc<str>>) {
    let terminal_end = match error {
        script::native::ActionError::Cancelled => script::native::WalkEnd::Cancelled,
        script::native::ActionError::UserInput => script::native::WalkEnd::UserInput,
        _ => script::native::WalkEnd::Failed,
    };
    (terminal_end, Some(Arc::from(error.to_string())))
}

/// Retire a native walk with no compat owner: a named request must be the live
/// walk's.
fn retire_native_walk(
    bot: &mut NavBot,
    request_id: Option<u64>,
    end: script::native::WalkEnd,
) -> bool {
    if request_id.is_some_and(|request_id| bot.walk_request_id != request_id) {
        return false;
    }
    super::super::script_walk::abort_walk_on_bot_with_end(bot, end);
    true
}

/// Same compat identity and route after a reconnect carry was re-armed.
pub(super) fn already_following(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request_id: u64,
    key: (WorldTile, i32, bool, bool, bool),
    exclusions: &ScriptRouteExclusions,
) -> bool {
    request_id != 0
        && navs
            .lock()
            .expect("navs mutex poisoned")
            .get(name)
            .is_some_and(|bot| bot.compat_walk_is_following(request_id, key, exclusions))
}
