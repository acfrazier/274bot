use super::super::NavBot;
use super::*;
use api::interact::Driver;
use nav_executor::TravelOptions;
use nav_planner::bank_fetch::BankStep;
use std::sync::Arc;

pub(super) fn step_follow_and_publish<D: Driver>(
    driver: &mut D,
    cx: &NavStepContext<'_>,
    armed: &ArmedRouteSnapshot,
    arrival: &RouteArrivalCheck,
    suppress_follow: bool,
) {
    let mut all = lock_navs(cx.navs);
    let Some(bot) = all.get_mut(cx.name) else {
        return;
    };
    if bot.native_walk.as_ref().is_some_and(|owner| !owner.live()) {
        abort_walk_on_bot(bot);
    }
    if bot.has_route() {
        // `requested_route == armed`: the arrival above is for this walk.
        if arrival.arrived && bot.bank_fetch.is_none() && bot.requested_route == armed.armed {
            let guard_locked = guard_owns_input(bot, cx.snapshot.tick() as u16);
            owe_walk_guard_off(bot);
            if !guard_locked {
                finish_walk_guard(driver, cx.snapshot, bot, Some(cx.name));
            }
            if bot.tracks_door_crossing() {
                bot.traveller
                    .observe_door_crossing(cx.snapshot, &mut bot.crossing_tracker);
                if let Some(crossing) = bot.crossing_tracker.take() {
                    retain_door_crossing(bot, crossing);
                }
            }
            bot.traveller.clear();
            settle_route_end(bot, false);
        } else if !suppress_follow {
            if let Some(route) = bot.route_path_for_follow() {
                follow_bot_route(driver, cx, bot, armed, arrival, &route);
            }
        }
    }
    // Publish while the navigation lock is still held: a Stop's reset
    // and retirement then run wholly before or wholly after this
    // read-and-publish, so a retired run's destination cannot return.
    record_walk_no_progress(
        cx.name,
        bot,
        cx.here,
        cx.snapshot.tick(),
        bot.walk_guard
            .as_ref()
            .is_some_and(|guard| guard.blocks_follow(cx.snapshot.tick() as u16))
            .then_some(WalkWaitReason::WalkGuard),
    );
    publish_script_walk(cx.statuses, cx.name, bot.route_destination());
}

pub(super) fn follow_bot_route<D: Driver>(
    driver: &mut D,
    cx: &NavStepContext<'_>,
    bot: &mut NavBot,
    armed: &ArmedRouteSnapshot,
    arrival: &RouteArrivalCheck,
    route: &crate::walk_plan::RoutePath,
) {
    let walking_stand = bot.bank_fetch.as_ref().is_some_and(|p| {
        matches!(
            p.steps.front(),
            Some(BankStep::Walk { x, z, level })
                if route.destination().x == *x
                    && route.destination().z == *z
                    && route.destination().level == *level
        )
    });
    // Compat's explicit guards run at their original follow-only seam.
    if bot
        .admission
        .as_ref()
        .is_some_and(|admission| admission.compat_v1)
        && bot.walk_guard_off.is_none()
    {
        let op = tick_walk_guard(
            driver,
            cx.snapshot,
            &mut bot.walk_guard,
            bot.condition
                .current()
                .filter(|fact| fact.tick == cx.snapshot.tick()),
            Some(cx.name),
            bot.cure_poison,
        );
        record_unprotectable(bot, cx.snapshot.tick(), op.as_ref());
    }
    let skip_follow = !bot.has_route()
        || bot
            .walk_guard
            .as_ref()
            .is_some_and(|guard| guard.blocks_follow(cx.snapshot.tick() as u16));
    if !skip_follow {
        let borrowed_world = cx.borrowed_world();
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        let mut file_send = None;
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        let tracked = bot
            .file_walk
            .as_ref()
            .filter(|trace| trace.request == bot.route_request_id)
            .map(|trace| (trace.request, driver.packet_commit_count()));
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        let on_event: Option<Box<dyn FnMut(nav_executor::TravelEvent) + '_>> =
            if let Some((request, _)) = tracked {
                let raw_player_info = cx.snapshot.gens().player_info;
                let here = cx.here.map(|(x, z, level)| WorldTile { x, z, level });
                let file_send = &mut file_send;
                Some(Box::new(move |event| {
                    match &event {
                        nav_executor::TravelEvent::WalkAttempt {
                            aim,
                            at,
                            refusal: None,
                            ..
                        } => {
                            *file_send = Some(crate::scenario_luau::WalkSend {
                                nav_request: request,
                                aim: *aim,
                                sent_from: *at,
                                raw_player_info,
                                commit: 0,
                                door: None,
                            });
                        }
                        // Only a contracted door crossing records a send; any
                        // other transport leaves `file_send` empty, so its
                        // commit marks the continuation unsupported below.
                        nav_executor::TravelEvent::TransportAttempt {
                            kind: nav_planner::transport::TransportKind::Door,
                            actual_id,
                            target,
                            option,
                            refusal: None,
                            ..
                        } if crate::scenario_luau::walk_door(*actual_id, *target, *option) => {
                            if let Some(from) = here {
                                *file_send = Some(crate::scenario_luau::WalkSend {
                                    nav_request: request,
                                    aim: *target,
                                    sent_from: from,
                                    raw_player_info,
                                    commit: 0,
                                    door: Some(*actual_id),
                                });
                            }
                        }
                        _ => {}
                    }
                }))
            } else {
                None
            };
        #[cfg(not(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        )))]
        let on_event = None;
        let follow_outcome = {
            let spell_data = api::game_data::for_revision(driver.revision()).ok();
            let mut options = TravelOptions {
                staves: spell_data
                    .as_deref()
                    .map(|data| data as &dyn api::spell_requirements::StaffSupply),
                // Exact arrival matches the armed walk's destination.
                close_enough: 0,
                door_crossings: bot
                    .tracks_door_crossing()
                    .then_some(&mut bot.crossing_tracker),
                teleports: borrowed_world
                    .map(|world| nav_planner::transport::GraphView::teleports(&world.graph)),
                edges: borrowed_world
                    .map(|world| nav_planner::transport::GraphView::edges(&world.graph)),
                quest_evidence: bot.route_quest_evidence.as_ref(),
                crossing_dialogues: crate::walk_arm::crossing_dialogues(driver.revision()),
                crossing_dialogue_prefer: bot.route_dialogue_prefer.clone(),
                on_event,
                ..TravelOptions::default()
            };
            if let Some(content) = route.prereq_content() {
                options.refusal_texts = Arc::clone(&content.refusal_texts);
                options.crossing_passes = Arc::clone(&content.crossing_passes);
            }
            match route.plan_for_follow() {
                Some(plan) => bot
                    .traveller
                    .follow_plan(driver, cx.snapshot, plan, &mut options),
                None => route.legacy_route().and_then(|route| {
                    bot.traveller.follow_shared(
                        driver,
                        cx.snapshot,
                        Arc::clone(route),
                        &mut options,
                    )
                }),
            }
        };
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if let Some((_, before)) = tracked {
            let commit = driver.packet_commit_count();
            let trace = bot.file_walk.as_mut().expect("tracked trace");
            match file_send {
                // A ground walk is one MOVE_GAMECLICK. A contracted door open
                // is the client's paired MOVE_OPCLICK + OPLOC1 (client
                // interact_with_loc; engine MoveClickHandler.ts:26-29).
                Some(mut send)
                    if before.and_then(|before| {
                        before.checked_add(if send.door.is_some() { 2 } else { 1 })
                    }) == commit
                        && commit.is_some() =>
                {
                    send.commit = commit.expect("verified physical commit");
                    trace.send = Some(send);
                }
                None if before.is_some() && before == commit => {}
                _ => trace.unsupported_continuation = true,
            }
        }
        if let Some(crossing) = bot.crossing_tracker.take() {
            retain_door_crossing(bot, crossing);
        }
        let owned_estimated_end = arrival.estimated_endpoint
            && bot.requested_route == armed.armed
            && bot.route_request_id == bot.walk_request_id
            && bot.bank_fetch.is_none();
        let reached_endpoint = follow_outcome
            .as_ref()
            .is_some_and(|outcome| matches!(outcome, nav_executor::TravelOutcome::Arrived { .. }));
        if reached_endpoint {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                slot = cx.name,
                "gather-approach route-end request={} arrival={:?} loc={:?} armed={:?} endpoint={:?} endpoint_arrived_at={:?} server={:?} arrived={} outcome={follow_outcome:?}",
                bot.walk_request_id,
                armed.arrival,
                armed.loc_id,
                armed.armed,
                armed.endpoint,
                arrival.endpoint_arrival,
                cx.here,
                arrival.arrived,
            );
        }
        if !owned_estimated_end || !reached_endpoint {
            apply_nav_follow_outcome(bot, follow_outcome, walking_stand);
        }
    }
    if !bot.has_route() {
        owe_walk_guard_off(bot);
        finish_walk_guard(driver, cx.snapshot, bot, Some(cx.name));
    }
}
