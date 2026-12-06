use super::super::{NavBot, ScriptWalkArm};
use super::*;
use api::bank_memory::BankMemory;
use api::interact::Driver;
use api::snapshot::WorldTile;
use nav_planner::arrival::ArrivalKind;
use nav_planner::router::FindOptions;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn lock_navs<'a>(
    navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
) -> crate::SharedMutexGuard<'a, HashMap<String, NavBot>> {
    #[cfg(test)]
    STEP_NAV_LOCK_COUNT.with(|count| count.set(count.get() + 1));
    navs.lock().expect("navs mutex poisoned")
}

impl<'a> NavStepContext<'a> {
    pub(super) fn borrowed_world(&self) -> Option<&'a NavWorld> {
        self.world.map(Arc::as_ref)
    }
}

/// One pump step of a uid's nav bot: advance a pending BankBudget session
/// first, then poll the armed route through [`Traveller::follow`] one step
/// against `snapshot`. `here` is the player's world tile when the body
/// decoded one (else the bot stands still). `world` is the shared, owned
/// nav-world handle so a stale offscene endpoint can be re-queued through
/// the route-work service without retaining a per-bot world copy.
/// Mirrors the armed route's dest into the status row's `walk_*` fields
/// (`-1` when idle). A live modeled loc's full-footprint arrival gates both
/// early settlement and route-end receipts; the route-work service refreshes
/// an estimated endpoint when the target enters scene. `reach` yields the slot's
/// cached reach view for ordinary destinations and is asked only when that
/// rule needs a probe (`0 < dist <= radius` on the dest's level). `bank` is
pub(crate) fn step_nav_bot<D: Driver>(
    driver: &mut D,
    cx: NavStepContext<'_>,
    bank: Option<&RwLock<BankMemory>>,
    reach: impl FnOnce() -> Arc<api::query::ReachQueryView>,
) {
    if step_pre_follow_guards(driver, &cx) || cx.hold {
        // The random-event freeze: the follow is not stepped while the
        // guardian holds the slot, and the armed route stays latched so it
        // resumes when the hold lifts. BankBudget steps freeze the same way.
        return;
    }
    if step_disconnected_or_bank_fetch(driver, &cx) {
        return;
    }
    // Resolve arrival before the follow lock: the reach view lives behind
    // the script slot, and the slot locks before navs, never after.
    let armed = read_armed_route(&cx);
    let arrival = evaluate_route_arrival(&cx, &armed, reach);
    // Refresh newly observable geometry, or a vanished footprint whose old
    // stand no longer satisfies tile arrival. An unchanged estimate never
    // restarts its worker.
    let suppress_follow = if arrival.invalid_endpoint {
        let mut refresh = None;
        match prepare_endpoint_refresh(&cx, &armed, &mut refresh) {
            EndpointRefreshOutcome::BotMissing => return,
            EndpointRefreshOutcome::Ready { suppress_follow } => {
                if let Some(refresh) = refresh {
                    dispatch_endpoint_refresh(&cx, bank, refresh);
                }
                suppress_follow
            }
        }
    } else {
        false
    };
    step_follow_and_publish(driver, &cx, &armed, &arrival, suppress_follow);
}

pub(super) fn step_pre_follow_guards<D: Driver>(driver: &mut D, cx: &NavStepContext<'_>) -> bool {
    let mut all = lock_navs(cx.navs);
    let Some(bot) = all.get_mut(cx.name) else {
        return false;
    };
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    if let Some(trace) = bot.file_walk.as_ref() {
        use crate::scenario_luau::{in_walk_ground, walk_door};
        use nav_planner::router::Leg;
        use nav_planner::transport::TransportKind;
        let unsupported = trace.unsupported_continuation
            || bot.bank_fetch.is_some()
            || bot.walk_guard_off.is_some()
            || bot.combat_prayer_off.is_some()
            || !cx
                .here
                .is_some_and(|(x, z, level)| in_walk_ground(WorldTile { x, z, level }))
            || bot.route_path_for_follow().is_some_and(|route| {
                // Ground legs inside the audited walk ground, or one of the
                // contracted closed doors (plan::WALK_CITATIONS).
                if let Some(legacy) = route.legacy_route() {
                    legacy.legs.iter().any(|leg| match leg {
                        Leg::Walk { tiles } => !tiles.iter().copied().all(in_walk_ground),
                        Leg::Transport { edge } => {
                            edge.kind != TransportKind::Door
                                || !walk_door(edge.loc_id, edge.at, edge.option)
                                || !in_walk_ground(edge.to)
                        }
                        Leg::Operate { .. } => true,
                    })
                } else {
                    !route.view().is_some_and(|view| {
                        view.legs().all(|leg| match leg.walk_tiles() {
                            Some(tiles) => tiles.iter().copied().all(in_walk_ground),
                            None => leg.transport().is_some_and(|hop| {
                                hop.kind() == TransportKind::Door
                                    && walk_door(hop.loc_id(), hop.anchor(), hop.option())
                                    && in_walk_ground(hop.landing())
                            }),
                        })
                    })
                }
            });
        if unsupported {
            bot.file_walk
                .as_mut()
                .expect("observed trace")
                .unsupported_continuation = true;
            return true;
        }
    }
    if let Some(world) = cx.world {
        crate::admission::publish(bot, world, cx.snapshot, cx.map_members, Some(cx.name));
    }
    let input_available = (bot.walk_guard_off.is_some() || bot.combat_prayer_off.is_some())
        && !cx.hold
        && !guard_owns_input(bot, cx.snapshot.tick() as u16)
        && !slot_teleport_owns_input(bot);
    if cx
        .snapshot
        .stats()
        .iter()
        .any(|stat| stat.index == 3 && stat.effective == 0)
    {
        bot.walk_guard = None;
        bot.walk_guard_off = None;
        bot.combat_prayer_off = None;
    } else if bot.walk_guard_off.is_some() && input_available {
        finish_walk_guard(driver, cx.snapshot, bot, Some(cx.name));
        // Only the first pacing window defers navigation. Cleanup
        // may watch one off retry while later follow/bank work runs.
        if bot
            .walk_guard_off
            .as_ref()
            .is_some_and(|off| off.blocks_nav(cx.snapshot.tick() as u16))
        {
            record_walk_no_progress(
                cx.name,
                bot,
                cx.here,
                cx.snapshot.tick(),
                Some(WalkWaitReason::WalkGuard),
            );
            return true;
        }
    }
    if input_available && bot.combat_prayer_off.is_some() {
        finish_combat_prayers(driver, cx.snapshot, bot, Some(cx.name));
    }
    if bot.combat_prayer_off.is_some() {
        record_walk_no_progress(
            cx.name,
            bot,
            cx.here,
            cx.snapshot.tick(),
            Some(WalkWaitReason::CombatPrayerCleanup),
        );
        return true;
    }
    if cx.hold {
        record_walk_no_progress(
            cx.name,
            bot,
            cx.here,
            cx.snapshot.tick(),
            Some(WalkWaitReason::RandomEventHold),
        );
    }
    false
}

pub(super) fn step_disconnected_or_bank_fetch<D: Driver>(
    driver: &mut D,
    cx: &NavStepContext<'_>,
) -> bool {
    if cx.here.is_none() {
        let mut all = lock_navs(cx.navs);
        if let Some(bot) = all.get_mut(cx.name) {
            record_walk_no_progress(cx.name, bot, cx.here, cx.snapshot.tick(), None);
            // A missing player cannot open/withdraw/wear; abort the latched
            // non-Walk step so disconnect does not hang with follow frozen.
            if bank_fetch_freezes_follow(bot) {
                abort_bank_fetch(bot, "no player tile (disconnected)");
            }
        }
        return true;
    }
    let mut all = lock_navs(cx.navs);
    if let Some(bot) = all.get_mut(cx.name) {
        if bot.native_walk.as_ref().is_some_and(|owner| !owner.live()) {
            abort_walk_on_bot(bot);
        }
        if bot.bank_fetch.is_some() {
            if guard_owns_input(bot, cx.snapshot.tick() as u16) {
                record_walk_no_progress(
                    cx.name,
                    bot,
                    cx.here,
                    cx.snapshot.tick(),
                    Some(WalkWaitReason::WalkGuard),
                );
                return true;
            }
            step_bank_fetch_on_bot(
                driver,
                cx.snapshot,
                bot,
                cx.borrowed_world(),
                cx.here,
                cx.map_members,
            );
            // Freeze follow for Open / Withdraw / Withdraw-X / Wear /
            // Close. Walk with a stand sub-route armed falls through
            // to Traveller::follow — never final_route mid-session.
            if bank_fetch_freezes_follow(bot) {
                record_walk_no_progress(
                    cx.name,
                    bot,
                    cx.here,
                    cx.snapshot.tick(),
                    Some(WalkWaitReason::BankStep),
                );
                publish_script_walk(cx.statuses, cx.name, bot.route_destination());
                return true;
            }
        }
    }
    false
}

pub(super) fn read_armed_route(cx: &NavStepContext<'_>) -> ArmedRouteSnapshot {
    let all = lock_navs(cx.navs);
    all.get(cx.name)
        .filter(|bot| bot.has_route() && bot.bank_fetch.is_none())
        .map(|bot| ArmedRouteSnapshot {
            armed: bot.requested_route,
            endpoint: bot.route_destination(),
            loc_id: bot.route_loc_id,
            estimated_geometry: bot.route_loc_geometry,
            arrival: bot.route_arrival,
        })
        .unwrap_or(ArmedRouteSnapshot {
            armed: None,
            endpoint: None,
            loc_id: None,
            estimated_geometry: (false, false),
            arrival: ArrivalKind::Reach,
        })
}

pub(super) fn evaluate_route_arrival(
    cx: &NavStepContext<'_>,
    armed: &ArmedRouteSnapshot,
    reach: impl FnOnce() -> Arc<api::query::ReachQueryView>,
) -> RouteArrivalCheck {
    let endpoint_arrival = armed
        .armed
        .zip(armed.endpoint)
        .and_then(|((to, radius, ..), from)| {
            armed.loc_id.and_then(|id| {
                api::query::loc_approach::arrived_at(cx.snapshot, from, to, radius, id)
            })
        });
    let target_gone = endpoint_arrival.is_none()
        && armed.armed.zip(armed.loc_id).is_some_and(|((to, ..), id)| {
            api::query::loc_approach::target_gone(cx.snapshot, to, id)
        });
    let live_geometry = (
        armed.loc_id.is_some()
            && armed.armed.is_some_and(|(to, ..)| {
                api::query::SceneQuery::new(cx.snapshot.scene(), None).contains(to)
            }),
        endpoint_arrival.is_some(),
    );
    let estimated_endpoint = armed.loc_id.is_some() && endpoint_arrival.is_none() && !target_gone;
    let arrived = cx
        .here
        .zip(armed.armed)
        .is_some_and(|((x, z, level), (to, radius, ..))| {
            let from = WorldTile { x, z, level };
            match armed.arrival {
                ArrivalKind::Area => arrived_in_area(cx.snapshot, from, to, radius),
                ArrivalKind::Reach => match armed.loc_id {
                    Some(id) if !target_gone => {
                        api::query::loc_approach::arrived_at(cx.snapshot, from, to, radius, id)
                            == Some(true)
                    }
                    _ => api::query::is_arrived(from, to, radius, reach),
                },
            }
        });
    let invalid_endpoint = !arrived
        && ((live_geometry.0 && !armed.estimated_geometry.0)
            || (live_geometry.1 && !armed.estimated_geometry.1)
            || (target_gone && armed.estimated_geometry.1));
    RouteArrivalCheck {
        endpoint_arrival,
        estimated_endpoint,
        arrived,
        invalid_endpoint,
    }
}

pub(super) fn prepare_endpoint_refresh(
    cx: &NavStepContext<'_>,
    armed: &ArmedRouteSnapshot,
    refresh_out: &mut Option<LiveRouteRefresh>,
) -> EndpointRefreshOutcome {
    let mut all = lock_navs(cx.navs);
    let Some(bot) = all.get_mut(cx.name) else {
        return EndpointRefreshOutcome::BotMissing;
    };
    if bot.native_walk.as_ref().is_some_and(|owner| !owner.live()) {
        abort_walk_on_bot(bot);
    }
    let still_owns_endpoint = bot.route_request_id == bot.walk_request_id
        && bot.requested_route == armed.armed
        && bot.route_destination() == armed.endpoint
        && bot.route_loc_id == armed.loc_id
        && bot.route_arrival == armed.arrival
        && bot.bank_fetch.is_none();
    if !still_owns_endpoint {
        return EndpointRefreshOutcome::Ready {
            suppress_follow: false,
        };
    }
    if bot.route_work_pending() || cx.world.is_none() {
        // A stale route cannot settle while route work is pending,
        // or before a world is available to refresh it.
        return EndpointRefreshOutcome::Ready {
            suppress_follow: true,
        };
    }
    let (to, radius, allow_teleports, allow_wilderness, allow_bank_fetch, zones) =
        armed.armed.expect("invalid endpoint has an armed request");
    *refresh_out = Some(LiveRouteRefresh {
        to,
        radius,
        loc_id: armed.loc_id,
        arrival: armed.arrival,
        options: FindOptions {
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            zones,
            ..FindOptions::default()
        },
        request_id: bot.walk_request_id,
        exclusions: bot.requested_exclusions.clone(),
        authority: bot.native_walk.clone(),
        quest_evidence: bot.route_quest_evidence.clone(),
        compat_tile_intent: bot.route_compat_tile_intent,
        danger: super::super::walk_permissions::DangerDecision::for_refresh(
            bot.admission.as_deref(),
        ),
    });
    // Keep the live owner and request correlation; only the old
    // endpoint and its Traveller run are replaced by route work.
    bot.traveller.clear();
    bot.clear_route();
    EndpointRefreshOutcome::Ready {
        suppress_follow: true,
    }
}

pub(super) fn dispatch_endpoint_refresh(
    cx: &NavStepContext<'_>,
    bank: Option<&RwLock<BankMemory>>,
    refresh: LiveRouteRefresh,
) {
    let mut state = WorldState::from_snapshot(cx.snapshot).with_map_members(cx.map_members);
    state.quest_evidence = refresh.quest_evidence;
    ScriptWalkArm {
        here: cx.here,
        world: cx.world.cloned(),
        navs: Arc::clone(cx.navs),
        name: cx.name.to_string(),
        state: Some(Arc::new(state)),
        bank: super::super::slot_bank_memory::planner_rows(bank),
    }
    .refresh_route_in_snapshot(
        cx.snapshot,
        super::super::script_nav::RouteAsk {
            radius: refresh.radius,
            retarget: true,
            exclusions: refresh.exclusions.as_deref().cloned().unwrap_or_default(),
            authority: refresh.authority,
            loc_id: refresh.loc_id,
            arrival: refresh.arrival,
            compat_tile_intent: refresh.compat_tile_intent,
            ..super::super::script_nav::RouteAsk::new(
                refresh.to.x,
                refresh.to.z,
                refresh.to.level,
                refresh.options,
                refresh.request_id,
                refresh.danger,
            )
        },
    );
}
