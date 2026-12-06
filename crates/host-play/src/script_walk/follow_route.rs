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
    let walking_stand = stand_walk_route(bot, route);
    tick_compat_guard(driver, cx, bot);
    let skip_follow = !bot.has_route()
        || bot
            .walk_guard
            .as_ref()
            .is_some_and(|guard| guard.blocks_follow(cx.snapshot.tick() as u16));
    if !skip_follow {
        let mut trace = FollowTrace::begin(driver, bot);
        let on_event = trace.on_event(cx);
        let follow_outcome = follow_route_outcome(driver, cx, bot, route, on_event);
        trace.finish(driver, bot);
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
            log_gather_route_end(cx, bot, armed, arrival, &follow_outcome);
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

/// Whether the route is the Walk step of a bank session's stand.
fn stand_walk_route(bot: &NavBot, route: &crate::walk_plan::RoutePath) -> bool {
    bot.bank_fetch.as_ref().is_some_and(|p| {
        matches!(
            p.steps.front(),
            Some(BankStep::Walk { x, z, level })
                if route.destination().x == *x
                    && route.destination().z == *z
                    && route.destination().level == *level
        )
    })
}

/// Compat's explicit guards run at their original follow-only seam.
fn tick_compat_guard<D: Driver>(driver: &mut D, cx: &NavStepContext<'_>, bot: &mut NavBot) {
    if !bot
        .admission
        .as_ref()
        .is_some_and(|admission| admission.compat_v1)
        || bot.walk_guard_off.is_some()
    {
        return;
    }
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

/// Drives the bot's travel for one tick along `route`, with the trace's event
/// recorder attached, and returns the follow's outcome.
fn follow_route_outcome<D: Driver>(
    driver: &mut D,
    cx: &NavStepContext<'_>,
    bot: &mut NavBot,
    route: &crate::walk_plan::RoutePath,
    on_event: Option<Box<dyn FnMut(nav_executor::TravelEvent) + '_>>,
) -> Option<nav_executor::TravelOutcome> {
    let borrowed_world = cx.borrowed_world();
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
        edges: borrowed_world.map(|world| nav_planner::transport::GraphView::edges(&world.graph)),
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
            bot.traveller
                .follow_shared(driver, cx.snapshot, Arc::clone(route), &mut options)
        }),
    }
}

/// Logs the gather-approach route end of a follow that reached its endpoint.
fn log_gather_route_end(
    cx: &NavStepContext<'_>,
    bot: &NavBot,
    armed: &ArmedRouteSnapshot,
    arrival: &RouteArrivalCheck,
    follow_outcome: &Option<nav_executor::TravelOutcome>,
) {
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
