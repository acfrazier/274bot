use super::*;

/// End the session's navigation: every route, find, bank-fetch session,
/// inspect, bank pick, carried walk and validated duel offer. With
/// `terminal_generation`, the same lifecycle receipt resets this state only
/// once. Returns whether it reset, so the caller can retire the published
/// script walk.
pub(crate) fn reset_script_nav(cell: &NavCell, terminal_generation: Option<u64>) -> bool {
    let mut guard = cell.lock().expect("navs mutex poisoned");
    let nav = &mut *guard;
    if let Some(generation) = terminal_generation {
        if nav
            .terminal_nav_reset_generation
            .is_some_and(|last| last >= generation)
        {
            return false;
        }
    }
    end_route_follow(nav);
    nav.reset_walk_outcome();
    route_inspect::reset_inspect(nav);
    nav.aux.bank_pick.reset();
    nav.carried_walk = None;
    nav.aux.duel_offer_partner = None;
    if let Some(generation) = terminal_generation {
        nav.terminal_nav_reset_generation = Some(generation);
    }
    true
}

/// [`reset_script_nav`] for the cell registered under `name` on the wall:
/// the cold control-thread entry. A missing cell has nothing to reset.
pub(crate) fn reset_script_nav_named(
    navs: &NavWall,
    name: &str,
    terminal_generation: Option<u64>,
) -> bool {
    nav_cell(navs, name).is_some_and(|cell| reset_script_nav(&cell, terminal_generation))
}

/// Keep the pending script receipt identity when watchdog nav replaces its
/// route, reusing the rare carry allocation but never granting a resend. The
/// reconstructed payload is only a receipt placeholder and must never be
/// replayed.
pub(in crate::script_runtime) fn preserve_recovery_walk_identity(cell: &NavCell) {
    let mut guard = cell.lock().expect("navs mutex poisoned");
    let bot = &mut *guard;
    if bot.native_walk.is_some() {
        return;
    }
    if bot.carried_walk.is_some()
        || bot.walk_request_id == 0
        || bot.walk_outcome_request_id == bot.walk_request_id
    {
        return;
    }
    let Some((to, radius, allow_teleports, allow_wilderness, allow_bank_fetch, _)) =
        bot.requested_route
    else {
        return;
    };
    bot.carried_walk = Some(Box::new(CarriedWalk {
        runtime_generation: None,
        route_generation: bot.route_generation,
        request: script::interact::InteractReq::WalkNear {
            x: to.x,
            z: to.z,
            level: to.level,
            radius,
            allow_teleports,
            allow_wilderness,
            compat_tile_intent: bot.route_compat_tile_intent,
            allow_bank_fetch,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: bot.walk_request_id,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
            allow_danger_zones: false,
        },
    }));
}

/// A reconnect the slot relogs through with its Load script's work held
/// (`SlotScript::reconnect_session_work`). The connection's route follow ends
/// as in [`reset_script_nav`]; the held script's published walk outcome and
/// the pure inspect/bank-pick results stay.
///
/// With `carry`, the armed walk is kept and re-armed under its own request id
/// on the relogged session ([`take_carried_walk`]), as frozen's paused
/// `WalkExecutor.walkTo` does (`AutoRelogin.ts:159-163`). A typed native walk
/// is never carried: its follow ends `Cancelled` to its owner, which
/// revalidates and re-walks.
pub(crate) fn hold_script_nav(cell: &NavCell, carry: Option<u64>) {
    {
        let mut guard = cell.lock().expect("navs mutex poisoned");
        let nav = &mut *guard;
        let route_generation = nav.route_generation;
        nav.aux.duel_offer_partner = None;
        let armed = nav.has_route() || nav.route_work_pending() || nav.aux.bank_fetch.is_some();
        let picking = nav.aux.bank_pick.walking(nav.route_generation);
        if let (Some(runtime_generation), true, true) = (carry, picking, !armed) {
            nav.carried_walk = Some(Box::new(CarriedWalk {
                runtime_generation: Some(runtime_generation),
                route_generation,
                request: script::interact::InteractReq::WalkNearestBank,
            }));
        } else if let (
            Some(runtime_generation),
            true,
            Some((to, radius, allow_teleports, allow_wilderness, allow_bank_fetch, _)),
            None,
        ) = (carry, armed, nav.requested_route, &nav.native_walk)
        {
            let request = carried_walk_request(
                nav,
                (
                    to,
                    radius,
                    allow_teleports,
                    allow_wilderness,
                    allow_bank_fetch,
                ),
            );
            nav.carried_walk = Some(Box::new(CarriedWalk {
                runtime_generation: Some(runtime_generation),
                route_generation,
                request,
            }));
        }
        end_route_follow(nav);
    }
}

fn carried_walk_request(
    nav: &NavBot,
    requested: (api::snapshot::WorldTile, i32, bool, bool, bool),
) -> script::interact::InteractReq {
    let (to, radius, allow_teleports, allow_wilderness, allow_bank_fetch) = requested;
    let (allow_prereq_dialogue, allow_quest_start) = nav
        .compat_walk
        .as_ref()
        .and_then(|walk| walk.outer.as_ref())
        .map_or((None, None), |outer| {
            (
                Some(outer.prereq_allow.dialogue),
                Some(outer.prereq_allow.quest_start),
            )
        });
    let (avoid, cross) = match nav.requested_exclusions.as_deref() {
        None => (Vec::new(), Vec::new()),
        Some(exclusions) => (
            exclusions.avoid_wire.clone(),
            exclusions
                .cross
                .iter()
                .map(|name| name.to_string())
                .collect(),
        ),
    };
    if radius > 0 {
        script::interact::InteractReq::WalkNear {
            x: to.x,
            z: to.z,
            level: to.level,
            radius,
            compat_tile_intent: nav.route_compat_tile_intent,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id: nav.walk_request_id,
            track_door_crossing: nav.track_door_crossing,
            avoid,
            cross,
            allow_danger_zones: nav.requested_danger_zones,
        }
    } else {
        script::interact::InteractReq::Walk {
            x: to.x,
            z: to.z,
            level: to.level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id: nav.walk_request_id,
            track_door_crossing: nav.track_door_crossing,
            avoid,
            cross,
            allow_danger_zones: nav.requested_danger_zones,
        }
    }
}

/// The walk a reconnect carried for the script run `runtime_generation`,
/// once: the caller dispatches it ahead of the run's own requests.
pub(crate) fn take_carried_walk(
    cell: &NavCell,
    runtime_generation: u64,
) -> Option<script::interact::InteractReq> {
    let carried = cell
        .lock()
        .expect("navs mutex poisoned")
        .carried_walk
        .take()?;
    (carried.runtime_generation == Some(runtime_generation)).then_some(carried.request)
}

fn end_route_follow(nav: &mut NavBot) {
    if nav.aux.bank_pick.walking(nav.route_generation) {
        nav.aux.bank_pick.reset();
    }
    nav.supersede_walk_route_work();
    nav.route_generation = nav.route_generation.wrapping_add(1);
    nav.cancel_advisory_route_work(
        "Advisory route was cancelled when the host ended route work; the script may ask again",
    );
    nav.requested_route = None;
    nav.door_crossing = None;
    nav.track_door_crossing = false;
    nav.crossing_tracker = Default::default();
    nav.traveller.clear();
    nav.clear_route();
    nav.aux.bank_fetch = None;
    nav.walk_request_id = 0;
    nav.route_quest_evidence = None;
    nav.route_bypass_quest = None;
    crate::script_runtime::script_walk::owe_walk_guard_off(nav);
    nav.end_native_walk(script::native::WalkEnd::Cancelled);
    nav.admission_pending = false;
    nav.walk_protected_items = None;
    if nav
        .assess_result
        .as_ref()
        .is_some_and(|result| !result.0.live())
    {
        nav.assess_result = None;
    }
    nav.risk_refusal = None;
    nav.admission = None;
    nav.assessment = None;
    nav.route_basis = None;
}
