use super::super::{log_walk_arm_bot, NavBot, ScriptWalkArm};
use super::*;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::router::FindOptions;
use std::collections::HashMap;
use std::sync::Arc;

/// The takeover facts the slot reports beside its frame.
pub(crate) struct ManualTakeover {
    pub(crate) client_active: bool,
    pub(crate) tick: u64,
    pub(crate) pause_owner: bool,
}

/// The single takeover seam, called before frontend and script consumers.
/// `hold` freezes automatic follow but never suppresses human intent.
pub(crate) fn take_manual_walk_ownership(
    scripts: &super::super::ScriptWall,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    frame: crate::SlotFrameInput,
    takeover: ManualTakeover,
) -> bool {
    let ManualTakeover {
        client_active,
        tick,
        pause_owner,
    } = takeover;
    let count = frame.manual_move_count();
    if count == 0 {
        return false;
    }
    let script = super::super::script_slot(scripts, name);
    let mut slot = script
        .as_ref()
        .map(|slot| slot.lock().expect("slot mutex poisoned"));
    let mut live = takeover_live(slot.as_deref(), pause_owner);
    live.eligible &= client_active;
    live.live_work &= client_active;
    let mut all = navs.lock().expect("navs mutex poisoned");
    if !all.contains_key(name) {
        all.insert(name.to_owned(), NavBot::default());
    }
    let bot = all
        .get_mut(name)
        .expect("the slot intent counter was inserted");
    bot.user_move_intent_seq = bot.user_move_intent_seq.saturating_add(count as u64);
    // Retained request metadata also deduplicates completed walks; it is
    // not evidence of active work. Route-less families keep their own owner.
    let walk_work_live = bot.walk_work_live();
    let native_walk_live = bot.native_walk.as_ref().is_some_and(|owner| owner.live());
    let active_walk = walk_work_live || native_walk_live;
    if !live.eligible || !(active_walk || live.live_work) {
        return false;
    }
    let host_walk_facts = host_walk_facts(bot);
    bot.cancel_for_manual_input();
    // End watchdog ownership before the ordinary Pause entry can defer it.
    if let Some(slot) = slot.as_mut() {
        slot.note_manual_walk_takeover(bot.user_move_intent_seq, tick);
        let _ = slot.abort_owned_recovery();
    }
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        slot = name,
        "walk outcome=cancelled reason=UserInput request={} generation={} intent_seq={} source={:?} manual_steps={} tick={} live_work={} active_walk={} live_native_owner={} live_walking_operation={} api_session={} load_active={} pause_owner={} native_walk_live={} walk_work_live={} route={} compact_route={} has_route={} pending_route={} route_ticket={} route_work_pending={} bank_fetch={} carried_walk={}",
        bot.walk_outcome_request_id,
        bot.walk_outcome_generation,
        bot.user_move_intent_seq,
        frame.manual_move_intent,
        frame.manual_steps,
        tick,
        live.live_work,
        active_walk,
        live.live_native_owner,
        live.live_walking_operation,
        live.api_session,
        live.load_active,
        pause_owner,
        native_walk_live,
        walk_work_live,
        host_walk_facts[0],
        host_walk_facts[1],
        host_walk_facts[2],
        host_walk_facts[3],
        host_walk_facts[4],
        host_walk_facts[5],
        host_walk_facts[6],
        host_walk_facts[7],
    );
    drop(all);
    if pause_owner {
        if let Some(slot) = slot.as_mut() {
            pause_script(slot, navs, name);
        }
    }
    true
}

/// The live work a manual step takes over from, read under the slot lock.
struct TakeoverLive {
    eligible: bool,
    live_native_owner: bool,
    live_walking_operation: bool,
    api_session: bool,
    load_active: bool,
    live_work: bool,
}

/// Reads the slot's live work for a takeover: the client must be active and
/// the slot wanted running, and some owner or operation must be live.
fn takeover_live(slot: Option<&script::SlotScript>, pause_owner: bool) -> TakeoverLive {
    let eligible =
        slot.is_some_and(|slot| slot.want_run && slot.state() == script::RunState::Running);
    let live_native_owner = slot.is_some_and(|slot| slot.live_native_owner());
    let live_walking_operation = slot.is_some_and(|slot| slot.live_walking_operation());
    let api_session = slot.is_some_and(|slot| slot.api_session_takes_manual_input());
    let load_active = slot.is_some_and(|slot| slot.surface_active());
    let live_work = eligible
        && (api_session
            || live_walking_operation
            || live_native_owner
            || (pause_owner && load_active));
    TakeoverLive {
        eligible,
        live_native_owner,
        live_walking_operation,
        api_session,
        load_active,
        live_work,
    }
}

/// Which walk owners a bot holds, in the order the takeover log names them.
fn host_walk_facts(bot: &NavBot) -> [bool; 8] {
    [
        bot.route.is_some(),
        bot.compact_route.is_some(),
        bot.has_route(),
        bot.pending_route.is_some(),
        bot.route_ticket.is_some(),
        bot.route_work_pending(),
        bot.bank_fetch.is_some(),
        bot.carried_walk.is_some(),
    ]
}

/// Operator Pause of the slot's script. Frozen stops clicking at the paused
/// `await` and carries on the same walk after Resume, so the host ends the
/// route it is following and carries it ([`hold_script_nav`], as a
/// reconnect does); the first dispatch after Resume re-sends it once
/// ([`resumed_walk`]). A BankBudget session latched on the route ends with
/// the follow and is re-planned by the re-sent walk: its withdrawals and
/// wears were planned from the pack and bank memory at arm time, which the
/// operator may change while paused (a session never deposits). A watchdog
/// recovery walk is not the script's: the watchdog re-arms it on Resume
/// itself.
pub(crate) fn pause_script(
    slot: &mut script::SlotScript,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) {
    let recovery = slot.watchdog().recovering_anchor().is_some();
    let generation = slot.runtime_generation();
    slot.pause();
    if recovery {
        abort_script_walk(navs, name);
    } else {
        super::super::hold_script_nav(navs, name, Some(generation));
    }
}

/// The carried walk the first dispatch after a Resume or a relog sends,
/// if it still applies: not when a request in `queued` replaces it (a
/// newer walk, a nearest-bank walk, an abort) and not when the player
/// already stands within its arrival radius (`arrived`).
pub(crate) fn resumed_walk<'a>(
    carried: Option<script::interact::InteractReq>,
    queued: impl IntoIterator<Item = &'a script::interact::InteractReq>,
    arrived: impl FnOnce(WorldTile, i32) -> bool,
) -> Option<script::interact::InteractReq> {
    use script::interact::InteractReq;
    let carried = carried?;
    let superseded = queued.into_iter().any(|op| {
        matches!(
            op,
            InteractReq::Walk { .. }
                | InteractReq::WalkNear { .. }
                | InteractReq::WalkNearestBank
                | InteractReq::AbortWalk { .. }
        )
    });
    if superseded {
        return None;
    }
    let target = match &carried {
        InteractReq::Walk { x, z, level, .. } => Some((
            WorldTile {
                x: *x,
                z: *z,
                level: *level,
            },
            0,
        )),
        InteractReq::WalkNear {
            x,
            z,
            level,
            radius,
            ..
        } => Some((
            WorldTile {
                x: *x,
                z: *z,
                level: *level,
            },
            *radius,
        )),
        _ => None,
    };
    if target.is_some_and(|(dest, radius)| arrived(dest, radius)) {
        return None;
    }
    Some(carried)
}

pub(in super::super) fn recovery_walk_idle(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) -> bool {
    let all = navs.lock().expect("navs mutex poisoned");
    let Some(bot) = all.get(name) else {
        return true;
    };
    !bot.route_work_pending() && !bot.has_route()
}

/// Apply a watchdog nav action. Only `ArmWalk` queues work, so only it copies
/// the borrowed gating facts into the queued route request. Every other action
/// copies nothing.
pub(crate) fn apply_watchdog_nav_action(
    action: script::WatchdogAction,
    snapshot: Option<&GameSnapshot>,
    nav: WatchdogNav<'_>,
) {
    let WatchdogNav {
        here,
        navs,
        world,
        state,
        bank,
        name,
    } = nav;
    match action {
        script::WatchdogAction::AbortWalk => abort_script_walk(navs, name),
        script::WatchdogAction::ArmWalk { x, z, level } => {
            let Some(snapshot) = snapshot else {
                return;
            };
            super::super::script_nav::preserve_recovery_walk_identity(navs, name);
            let arm = ScriptWalkArm {
                here,
                world: world.clone(),
                navs: Arc::clone(navs),
                name: name.to_string(),
                state: state.cloned(),
                bank: super::super::slot_bank_memory::planner_rows(bank),
            };
            let armed = arm.queue_route_in_snapshot(
                snapshot,
                WorldTile { x, z, level },
                FindOptions::default(),
                script::watchdog::WALK_RADIUS,
                true,
                0,
            );
            if !armed {
                abort_script_walk(navs, name);
            }
        }
        _ => {}
    }
}

pub(super) fn arrived_in_area(
    snapshot: &GameSnapshot,
    here: WorldTile,
    to: WorldTile,
    radius: i32,
) -> bool {
    nav_planner::arrival::arrived_in_area(here, to, radius, |tile| {
        let scene = api::query::SceneQuery::new(snapshot.scene(), None);
        scene.contains(tile) && scene.walkable(tile)
    })
}

pub(super) fn retain_door_crossing(bot: &mut NavBot, crossing: nav_executor::DoorCrossing) {
    // Do not attribute an old route's crossing to a pending retarget.
    if bot.tracks_door_crossing() {
        bot.door_crossing = Some((bot.route_request_id, Arc::new(crossing)));
    }
}

/// The armed walk's route ended (arrived, or frozen `'blocked'`): clear it
/// and publish the settled outcome for the armed request.
pub(super) fn settle_route_end(bot: &mut NavBot, blocked: bool) {
    bot.clear_route();
    bot.crossing_tracker = Default::default();
    if bot.bank_fetch.is_none() {
        if let Some((to, radius, allow_teleports, ..)) = bot.requested_route {
            if bot.walk_request_id != 0
                && bot.route_request_id == bot.walk_request_id
                && bot.armed_outcome_may_publish(bot.walk_request_id)
            {
                bot.note_route_end(
                    bot.route_generation,
                    bot.walk_request_id,
                    super::super::script_nav::EndedRoute {
                        to,
                        radius,
                        allow_teleports,
                    },
                    blocked,
                );
            }
        }
    }
}

/// Mid-follow Stall / Refused / Blocked / GaveUp publish a failed outcome
/// with the armed walk's isolate request id so the matching wait returns
/// false. A follow that reaches the end of the armed walk's route publishes
/// a settled (not failed) outcome for that id: frozen `WalkExecutor`
/// returns true at the path terminal whether or not `isArrived` holds there
/// (`WalkExecutor.ts:316-325`, `'closest'`), and a radius route ends on its
/// approach tile, which the reach-aware rule may not call arrival. Both
/// publish only for a route installed for the armed request id
/// (`route_request_id`): an old route still followed after a retarget
/// neither settles nor fails the new walk. A bank fetch's stand sub-route is
/// not the armed walk's end, and request id 0 never publishes a route end.
/// Only genuinely pending follow work (None) keeps the caller timeout.
pub(crate) fn apply_nav_follow_outcome(
    bot: &mut NavBot,
    outcome: Option<nav_executor::TravelOutcome>,
    walking_stand: bool,
) {
    if outcome.is_some() && bot.route_request_id == bot.walk_request_id {
        bot.walk_no_progress.reset();
    }
    match outcome {
        Some(nav_executor::TravelOutcome::Arrived { .. }) => settle_route_end(bot, false),
        // Frozen `walkResilient` treats EndBlocked as a completed route for
        // compatibility. A native owner also receives the typed Traveller
        // outcome so it can reject arrival without losing the hop diagnosis.
        Some(
            failure @ nav_executor::TravelOutcome::Stalled {
                why: nav_executor::HopFailure::EndBlocked,
                ..
            },
        ) if bot.bank_fetch.is_none() => {
            settle_route_end(bot, true);
            bot.note_native_follow_failure(&failure);
        }
        Some(failure) => {
            publish_follow_failure(bot, &failure);
            bot.clear_route();
            if walking_stand {
                bot.bank_fetch = None;
            }
        }
        None => {}
    }
}

/// Publishes a failed follow against the route it ran: the armed route's own
/// failure, or the destination of a route that carries none. A superseded
/// route publishes nothing.
fn publish_follow_failure(bot: &mut NavBot, failure: &nav_executor::TravelOutcome) {
    if bot.route_request_id != bot.walk_request_id {
        log_walk_arm_bot(|| {
            format!(
                "follow failure of a superseded route route_request_id={} \
                 walk_request_id={} not published",
                bot.route_request_id, bot.walk_request_id
            )
        });
        return;
    }
    if let Some((to, radius, allow_teleports, ..)) = bot.requested_route {
        if bot.armed_outcome_may_publish(bot.walk_request_id) {
            bot.note_failure(
                bot.route_generation,
                bot.walk_request_id,
                to,
                radius,
                allow_teleports,
            );
            bot.note_native_follow_failure(failure);
        }
    } else if let Some(destination) = bot.route_destination() {
        if bot.armed_outcome_may_publish(bot.walk_request_id) {
            bot.note_failure(
                bot.route_generation,
                bot.walk_request_id,
                destination,
                0,
                bot.allow_teleports,
            );
            bot.note_native_follow_failure(failure);
        }
    }
}
