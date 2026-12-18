use super::super::play_status::lock_statuses;
use super::super::{NavBot, SlotStatus};
use super::*;
use api::snapshot::WorldTile;
use std::sync::{Arc, Mutex};

pub(super) fn walk_wait_details(
    bot: &NavBot,
    override_reason: Option<WalkWaitReason>,
    traveller_wait: Option<(
        nav_executor::TravelWaitReason,
        Option<WorldTile>,
        Option<nav_executor::LocId>,
    )>,
) -> WalkWaitDetails {
    let route_target = bot
        .requested_route
        .map(|(target, ..)| target)
        .or_else(|| bot.route_destination());
    let (reason, target, target_id) =
        wait_reason_and_target(bot, override_reason, traveller_wait, route_target);
    WalkWaitDetails {
        reason,
        target,
        target_id,
        aim: bot.traveller.current_aim(),
        route_target,
    }
}

/// The wait reason and the target it names, in precedence order: an explicit
/// override, a pending route request, the traveller's own wait, a route in
/// flight, then a bank step.
fn wait_reason_and_target(
    bot: &NavBot,
    override_reason: Option<WalkWaitReason>,
    traveller_wait: Option<(
        nav_executor::TravelWaitReason,
        Option<WorldTile>,
        Option<nav_executor::LocId>,
    )>,
    route_target: Option<WorldTile>,
) -> (
    WalkWaitReason,
    Option<WorldTile>,
    Option<nav_executor::LocId>,
) {
    if let Some(reason) = override_reason {
        return (reason, route_target, None);
    }
    if bot.route_work_pending() && (!bot.has_route() || bot.route_request_id != bot.walk_request_id)
    {
        return (WalkWaitReason::Route, route_target, None);
    }
    if let Some((reason, target, target_id)) = traveller_wait {
        return (WalkWaitReason::Traveller(reason), target, target_id);
    }
    if bot.route_work_pending() || bot.has_route() {
        return (WalkWaitReason::Route, route_target, None);
    }
    if bot.aux.bank_fetch.is_some() {
        return (WalkWaitReason::BankStep, route_target, None);
    }
    (WalkWaitReason::Route, route_target, None)
}

pub(super) fn record_walk_no_progress(
    name: &str,
    bot: &mut NavBot,
    here: Option<(i32, i32, i32)>,
    tick: u32,
    override_reason: Option<WalkWaitReason>,
) {
    if bot.walk_request_id == 0 || bot.requested_route.is_none() || !bot.walk_work_live() {
        bot.walk_no_progress.reset();
        return;
    }
    let Some((x, z, level)) = here else {
        bot.walk_no_progress.reset();
        return;
    };
    let tile = WorldTile { x, z, level };
    let Some(no_progress_ticks) = bot
        .walk_no_progress
        .observe(bot.walk_request_id, tile, tick)
    else {
        return;
    };
    let wait = walk_wait_details(bot, override_reason, bot.traveller.current_wait_status());
    log_walk_no_progress(name, bot.walk_request_id, tile, no_progress_ticks, wait);
}

pub(super) fn log_walk_no_progress(
    name: &str,
    request_id: u64,
    tile: WorldTile,
    no_progress_ticks: u32,
    wait: WalkWaitDetails,
) {
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        slot = name,
        "walk no-progress request={} tile={tile:?} no_progress_ticks={no_progress_ticks} reason={} target={:?} target_id={:?} aim={:?} route_target={:?}",
        request_id,
        wait.reason.as_str(),
        wait.target,
        wait.target_id.map(nav_executor::LocId::get),
        wait.aim,
        wait.route_target,
    );
}

/// Publish a script walk's destination into `name`'s status row. The caller
/// must still hold the navigation lock it read `destination` under, so that
/// a Stop's `reset_script_nav` and the retirement that follows it cannot
/// fall between the read and this write. Lock order stays script, then
/// navigation, then statuses; nothing takes navigation while holding statuses.
pub(super) fn publish_script_walk(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    destination: Option<WorldTile>,
) {
    #[cfg(test)]
    BEFORE_PUBLISH.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
    let mut rows = lock_statuses(statuses);
    if let Some(s) = rows.iter_mut().find(|s| s.username == name) {
        s.publish_script_walk(destination);
    }
}

impl WalkWaitReason {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Traveller(reason) => reason.as_str(),
            Self::Route => "route",
            Self::BankStep => "bank step",
            Self::WalkGuard => "walk guard",
            Self::CombatPrayerCleanup => "combat prayer cleanup",
            Self::RandomEventHold => "random-event hold",
        }
    }
}
