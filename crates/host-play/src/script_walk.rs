use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use api::bank_memory::BankMemory;
use api::condition::{BotCondition, PoisonState, WindowReset};
use api::interact::{ActionSpec, Driver, Interactions, OpTarget, SendResult};
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, ReadContext, SnapshotView, WorldTile};
use nav_executor::{TravelOptions, TravelWaitReason, Traveller};
use nav_planner::arrival::ArrivalKind;
use nav_planner::bank_fetch::{bank_access_tiles, is_bank_access, BankStep, SAME_BANK};
use nav_planner::router::{
    find_first_blocking_zones, find_first_with_avoid, find_with_avoid, FindOptions, Leg, Route,
    RouteError,
};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use parking_lot::RwLock;
use script::combat::guard::{WalkInput, WalkObservation, GUARD_PRAYER_WINDOW_TICKS};
use script::combat::risk::walk_net::NetRoute;
use script::combat::schedule::elapsed;
use script::combat::{GuardFailure, GuardOp, GuardProtect};

use super::play_status::lock_statuses;
use super::{
    log_walk_arm_bot, open_bank_at_here, BankFetchFlight, FlightTarget, NavBot, PendingBankFetch,
    ScriptWalkArm, SlotStatus,
};

#[cfg(test)]
thread_local! {
    // Count the actual pump lock sites without adding release-path state.
    static STEP_NAV_LOCK_COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
#[cfg(all(test, feature = "test-support", feature = "live-probe"))]
thread_local! {
    static WALK_ATTEMPT_CAPTURE: std::cell::RefCell<Option<Vec<serde_json::Value>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, feature = "test-support", feature = "live-probe"))]
fn is_walk_attempt_capture_active() -> bool {
    WALK_ATTEMPT_CAPTURE.with(|capture| capture.borrow().is_some())
}

#[cfg(all(test, feature = "test-support", feature = "live-probe"))]
fn record_walk_attempt_capture(event: serde_json::Value) {
    WALK_ATTEMPT_CAPTURE.with(|capture| {
        if let Some(events) = capture.borrow_mut().as_mut() {
            events.push(event);
        }
    });
}

#[cfg(all(test, feature = "test-support", feature = "live-probe"))]
impl NavBot {
    pub(crate) fn start_walk_attempt_capture() {
        WALK_ATTEMPT_CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
    }

    pub(crate) fn walk_attempt_capture_active() -> bool {
        is_walk_attempt_capture_active()
    }

    pub(crate) fn drain_walk_attempt_capture() -> Vec<serde_json::Value> {
        WALK_ATTEMPT_CAPTURE.with(|capture| {
            capture
                .borrow_mut()
                .as_mut()
                .map(std::mem::take)
                .unwrap_or_default()
        })
    }

    pub(crate) fn stop_walk_attempt_capture() {
        WALK_ATTEMPT_CAPTURE.with(|capture| *capture.borrow_mut() = None);
    }
}

/// Pumps a non-Walk BankBudget step may wait before a truthful abort.
const BANK_STEP_ATTEMPTS: u32 = 32;

fn legacy_route_tile(route: &Route, index: u16) -> Option<WorldTile> {
    let target = usize::from(index);
    let mut offset = 0usize;
    let mut operated_stand = None;
    for (leg_index, leg) in route.legs.iter().enumerate() {
        match leg {
            Leg::Walk { tiles } => {
                let skip = operated_stand
                    .take()
                    .is_some_and(|stand| tiles.first() == Some(&stand));
                let tiles = &tiles[usize::from(skip)..];
                if target >= offset {
                    if let Some(tile) = tiles.get(target - offset) {
                        return Some(*tile);
                    }
                }
                offset = offset.checked_add(tiles.len())?;
            }
            Leg::Transport { edge } => {
                let takeoff = edge.takeoff.unwrap_or(edge.at);
                let attached = leg_index
                    .checked_sub(1)
                    .and_then(|previous| route.legs.get(previous))
                    .is_some_and(
                        |leg| matches!(leg, Leg::Walk { tiles } if tiles.last() == Some(&takeoff)),
                    );
                if !attached {
                    if offset == target {
                        return Some(takeoff);
                    }
                    offset = offset.checked_add(1)?;
                }
            }
            Leg::Operate { action } => {
                operated_stand = Some(action.stand);
                let attached = leg_index.checked_sub(1).is_some_and(|previous| {
                    matches!(&route.legs[previous], Leg::Walk { tiles } if tiles.last() == Some(&action.stand))
                });
                if !attached {
                    if offset == target {
                        return Some(action.stand);
                    }
                    offset = offset.checked_add(1)?;
                }
            }
        }
    }
    None
}

pub(crate) fn step_poison_hold_on_bot(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    slot: Option<&str>,
) -> bool {
    let Some(until_index) = bot.poison_hold.as_ref().map(|hold| hold.until_index) else {
        return false;
    };
    let now = snapshot.tick() as u16;
    let fact = bot
        .condition
        .current()
        .copied()
        .filter(|fact| fact.tick == snapshot.tick());
    if fact.is_some_and(|fact| !matches!(fact.poison, PoisonState::Unknown { .. })) {
        // A fact always precedes the Unknown-only deadline. If the world is
        // temporarily unavailable, freeze until publication can reassess it.
        bot.admission_pending = true;
        return true;
    }
    let retreat = if let Some(route) = bot.compact_route.as_ref() {
        route
            .view()
            .and_then(|view| script::combat::risk::RoutePath::new(view).ok())
            .and_then(|path| path.point(until_index))
            .map(|point| point.tile)
    } else if let Some(world) = world {
        bot.route
            .as_ref()
            .and_then(|route| nav_planner::producer::route_view(world, route).ok())
            .and_then(|view| script::combat::risk::RoutePath::new(view).ok())
            .and_then(|path| path.point(until_index))
            .map(|point| point.tile)
    } else {
        bot.route
            .as_deref()
            .and_then(|route| legacy_route_tile(route, until_index))
    };
    let here = snapshot
        .tile()
        .map(|(x, z, level)| WorldTile { x, z, level });
    let at_retreat = retreat.is_some() && here == retreat;
    let window = fact.and_then(|fact| fact.poison_window);
    let remaining = window.map_or(api::condition::UNKNOWN_SETTLE_EDGES, |window| {
        window.remaining
    });

    if at_retreat {
        let hold = bot.poison_hold.as_mut().expect("hold was read above");
        if let Some(wait) = hold.start_wait(now, remaining) {
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Info,
                slot = slot.unwrap_or_default(),
                "poison-hold start until_index={until_index} started={} deadline={} remaining={}",
                wait.started,
                wait.deadline,
                wait.remaining(),
            );
        }
    }

    let Some(wait) = bot.poison_hold.as_mut().and_then(|hold| hold.wait.as_mut()) else {
        return false;
    };
    if let Some(window) = window {
        wait.recover_frame_gap(now, window);
    }
    let wait = *wait;
    if wait.ended(now) {
        let cause = window.map_or(WindowReset::IncompleteFact, |window| window.last_reset);
        let destination = bot.route_destination().or(retreat).or(here);
        if let Some(destination) = destination {
            let waited = wait.waited(now);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Info,
                slot = slot.unwrap_or_default(),
                "poison-hold end outcome=unsettled until_index={until_index} started={} deadline={} waited={waited} cause={cause:?}",
                wait.started,
                wait.deadline,
            );
            crate::admission::refuse(
                bot,
                world,
                destination,
                script::native::WalkRefusal::PoisonUnsettled { waited, cause },
            );
        }
        return true;
    }
    true
}

struct LiveRouteRefresh {
    to: WorldTile,
    radius: i32,
    loc_id: Option<i32>,
    options: FindOptions,
    arrival: ArrivalKind,
    request_id: u64,
    exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
    authority: Option<script::native::HostAuthority>,
    quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    compat_tile_intent: bool,
    /// The walk's own danger decision, from its retained admission.
    danger: super::walk_permissions::DangerDecision,
}

pub(crate) fn abort_script_walk(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) {
    if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
        abort_walk_on_bot(bot);
    }
}

/// Fold a compatibility transfer before the observer reports a Load terminal.
/// A true result consumes that Load terminal, not an inner native terminal.
pub(crate) fn observe_compat_walk(
    slot: &mut script::SlotScript,
    bot: &mut NavBot,
    here: Option<WorldTile>,
    name: &str,
) -> bool {
    use script::native::{ActionError, WalkEnd};

    let mut consumed = false;
    if let Some((run, request_id, result)) = slot.take_compat_walk_terminal() {
        let request_id = request_id.get();
        if bot.compat_walk_run() == Some(run)
            && bot.compat_walk_request_id() == Some(request_id)
            && bot.compat_walk_context_current()
            && bot.compat_walk_handed_over()
        {
            let (end, detail) = match result {
                Ok(receipt) => {
                    let detail = receipt.failure_detail();
                    (receipt.end, detail)
                }
                Err(error) => {
                    let end = match error {
                        ActionError::Cancelled => WalkEnd::Cancelled,
                        ActionError::UserInput => WalkEnd::UserInput,
                        _ => WalkEnd::Failed,
                    };
                    (end, Some(Arc::from(error.to_string())))
                }
            };
            consumed = bot.complete_compat_walk(request_id, end, detail);
            if consumed {
                slot.finish_compat_walk(request_id);
            }
        }
    }
    let Some(request_id) = bot.compat_walk_request_id() else {
        return consumed;
    };
    if !bot.compat_walk_context_current() {
        bot.retire_compat_walk(request_id);
        return consumed;
    }
    if bot.compat_walk_handed_over() {
        return true;
    }
    if !bot.compat_walk_direct_terminal() {
        return consumed;
    }

    // This is the terminal's first owner decision, including denied or failed
    // handovers. Keep the matched page's stamp, not this observer's tick.
    if let Some(observation) = bot.compat_walk_refusal() {
        if slot.record_gate_refusal(observation.fact.observed.run, observation) {
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Info,
                slot = name,
                "prereq refusal-record owner=compat request={} run={:?} tick={} sequence={}",
                request_id,
                observation.fact.observed.run,
                observation.fact.observed.tick,
                observation.fact.observed.sequence,
            );
        }
    }
    let run = bot.compat_walk_run().expect("retained compatibility run");
    if let Some(handover) = here.and_then(|here| bot.take_compat_walk_handover(here)) {
        let entry = match &handover.entry {
            script::native::HandoverEntry::NeedsStep(_) => "NeedsStep",
            script::native::HandoverEntry::GateRefused(_) => "GateRefused",
        };
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Info,
            slot = name,
            "prereq handover owner=compat entry={} request={} run={:?}",
            entry,
            request_id,
            run,
        );
        if let Err(error) = slot.accept_compat_walk_handover(run, handover) {
            bot.complete_compat_walk(
                request_id,
                WalkEnd::Refused,
                Some(Arc::from(format!(
                    "walk prerequisite handover was refused: {error:?}"
                ))),
            );
            // No runner owns this terminal. Let the ordinary observer retire
            // the admitted physical walk's release reservation.
            return false;
        }
        return true;
    }

    // An ordinary direct terminal keeps the existing observer/seat path.
    bot.retire_compat_walk(request_id);
    consumed
}

/// End the uid's walk follow and everything that shares its ownership. A
/// still-live native owner receives `Cancelled`; a revoked one nothing.
pub(super) fn abort_walk_on_bot(bot: &mut NavBot) {
    abort_walk_on_bot_with_end(bot, script::native::WalkEnd::Cancelled);
}

pub(super) fn abort_walk_on_bot_with_end(bot: &mut NavBot, end: script::native::WalkEnd) {
    let manual = end == script::native::WalkEnd::UserInput;
    if bot.bank_pick.walking(bot.route_generation) {
        bot.bank_pick.reset();
    }
    bot.route_generation = bot.route_generation.wrapping_add(1);
    bot.clear_route();
    // Only the walk's own route work ends here. A live advisory assessment has
    // its own owner, answers its own request, and outlives the walk.
    bot.supersede_walk_route_work();
    bot.requested_route = None;
    bot.end_native_walk(end);
    bot.route_loc_id = None;
    bot.route_loc_geometry = (false, false);
    bot.route_arrival = ArrivalKind::Reach;
    bot.route_quest_evidence = None;
    bot.walk_no_progress.reset();
    bot.walk_request_id = 0;
    if !manual {
        bot.clear_walk_outcome();
    }
    bot.traveller.clear();
    // Bank work and carried routes share the revoked walk's ownership.
    bot.bank_fetch = None;
    bot.carried_walk = None;
    owe_walk_guard_off(bot);
}

fn guard_view(snapshot: &GameSnapshot) -> SnapshotView<'_> {
    SnapshotView::new(
        Some(snapshot),
        EvidenceStamp {
            run: api::selected::RunKey {
                slot: 0,
                run: 0,
                session: 0,
            },
            tick: u64::from(snapshot.tick()),
            sequence: 0,
        },
    )
}

fn unprotectable_detail(protect: GuardProtect, reason: GuardFailure) -> Arc<str> {
    let (level, name) = match protect {
        GuardProtect::Magic => (37, "Protect from Magic"),
        GuardProtect::Missiles => (40, "Protect from Missiles"),
        GuardProtect::Melee => (43, "Protect from Melee"),
    };
    Arc::from(match reason {
        GuardFailure::PrayerLevel => format!("Prayer {level} needed for {name}"),
        GuardFailure::NoPrayerPoints => {
            format!("No Prayer points or prayer potion available for {name}")
        }
    })
}

pub(crate) fn apply_guard_op(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    op: &GuardOp,
    account: Option<&str>,
) -> bool {
    let _ = account;
    let (sent, kind, component) = match op {
        GuardOp::IfButton { component } if *component > 0 => {
            let ctx = ReadContext::new(snapshot);
            let sent = ctx.component(*component).is_some_and(|widget| {
                matches!(
                    Interactions::new(snapshot, driver).if_button(widget),
                    api::interact::SendResult::Sent { .. }
                )
            });
            (sent, "if-button", Some(*component))
        }
        GuardOp::Drink { name, .. } => {
            let sent = snapshot
                .inventory()
                .iter()
                .find(|row| {
                    row.def
                        .name
                        .as_deref()
                        .is_some_and(|got| got.eq_ignore_ascii_case(name.as_ref()))
                })
                .is_some_and(|item| {
                    matches!(
                        Interactions::new(snapshot, driver)
                            .interact(OpTarget::Item(item), ActionSpec::Label("Drink".into())),
                        api::interact::SendResult::Sent { .. }
                    )
                });
            (sent, "drink", None)
        }
        GuardOp::Eat { name } => {
            let sent = snapshot
                .inventory()
                .iter()
                .find(|row| {
                    row.def
                        .name
                        .as_deref()
                        .is_some_and(|got| got.eq_ignore_ascii_case(name.as_ref()))
                })
                .is_some_and(|item| {
                    matches!(
                        Interactions::new(snapshot, driver)
                            .interact(OpTarget::Item(item), ActionSpec::Label("Eat".into())),
                        api::interact::SendResult::Sent { .. }
                    )
                });
            (sent, "eat", None)
        }
        _ => return false,
    };
    #[cfg(test)]
    if sent {
        if let Some(account) = account {
            let item = match op {
                GuardOp::Eat { name } | GuardOp::Drink { name, .. } => Some(name.as_ref()),
                _ => None,
            };
            crate::combat_proof::record_guard(account, snapshot, kind, component, item);
        }
    }
    #[cfg(feature = "test-support")]
    if sent {
        if let Some(account) = account {
            crate::play_scripts::notify_guard_action_for_test(account, snapshot, op);
        }
    }
    let _ = (kind, component);
    sent
}

/// A serialized protect cleanup, used by retired walk guards and Combat raises.
/// In-flight guard switches may retain a previously owned style as fallback.
pub(crate) struct WalkGuardOff {
    component: i32,
    fallback_component: Option<i32>,
    admitted_tick: u16,
    nav_defer_tick: u16,
    start_at_first_pump: bool,
    awaiting_on: bool,
    off_tick: Option<u16>,
    retried: bool,
}

impl WalkGuardOff {
    pub(crate) fn blocks_nav(&self, tick: u16) -> bool {
        elapsed(tick, self.nav_defer_tick) < GUARD_PRAYER_WINDOW_TICKS
    }
}

pub(super) fn owe_walk_guard_off(bot: &mut NavBot) {
    bot.manual_guard_generation = None;
    if let Some(guard) = bot.walk_guard.take() {
        let awaiting_on = guard.pending_protect().is_some();
        let admitted_tick = guard.pending_protect_tick().unwrap_or_default();
        let (end, fallback_component) = guard.end();
        if let GuardOp::IfButton { component } = end {
            if component > 0 && bot.walk_guard_off.is_none() {
                bot.walk_guard_off = Some(WalkGuardOff {
                    component,
                    fallback_component,
                    admitted_tick,
                    nav_defer_tick: admitted_tick,
                    start_at_first_pump: !awaiting_on,
                    awaiting_on,
                    off_tick: None,
                    retried: false,
                });
            }
        }
    }
}

/// Stop's accepted Combat raises, serviced one off-click at a time by the
/// same bounded retirement state used by WalkGuard. No idle-slot allocation.
pub(crate) struct CombatPrayerOff {
    owned: script::combat::RaisedPrayers,
    awaiting_on: script::combat::RaisedPrayers,
    admitted_tick: u16,
    current: Option<WalkGuardOff>,
}

pub(crate) fn owe_combat_prayers_off(
    bot: &mut NavBot,
    owned: script::combat::RaisedPrayers,
    tick: u16,
) {
    if owned.is_empty() {
        return;
    }
    if let Some(debt) = bot.combat_prayer_off.as_mut() {
        debt.owned.merge(owned);
        debt.awaiting_on.merge(owned);
    } else {
        bot.combat_prayer_off = Some(CombatPrayerOff {
            owned,
            awaiting_on: owned,
            admitted_tick: tick,
            current: None,
        });
    }
}

pub(crate) fn finish_combat_prayers(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    account: Option<&str>,
) {
    if bot.combat_prayer_off.is_none() {
        return;
    }
    if snapshot
        .stats()
        .iter()
        .any(|stat| stat.index == 3 && stat.effective == 0)
    {
        bot.combat_prayer_off = None;
        return;
    }
    let Some(debt) = bot.combat_prayer_off.as_mut() else {
        return;
    };
    let Some(data) = prayer_cleanup_data(driver.revision()) else {
        return;
    };
    // Observe the whole mask while clicks are serialized. Once an accepted
    // raise was seen on, its first off row relinquishes ownership immediately.
    let age = elapsed(snapshot.tick() as u16, debt.admitted_tick);
    for fact in data.prayers() {
        if !debt.owned.contains(fact.varp) {
            continue;
        }
        let value = (snapshot.ingame() && snapshot.scene_state() == 2)
            .then(|| {
                snapshot
                    .varps()
                    .iter()
                    .find(|row| row.index == fact.varp)
                    .map(|row| row.value)
            })
            .flatten();
        if debt.awaiting_on.contains(fact.varp) {
            if age > GUARD_PRAYER_WINDOW_TICKS
                || (age == GUARD_PRAYER_WINDOW_TICKS && value != Some(1))
            {
                debt.owned.remove(fact.varp);
            } else if value == Some(1) {
                debt.awaiting_on.remove(fact.varp);
            }
        } else if value == Some(0) {
            debt.owned.remove(fact.varp);
        }
    }
    if debt.current.as_ref().is_some_and(|off| {
        data.prayers()
            .iter()
            .any(|fact| fact.button_com == off.component && !debt.owned.contains(fact.varp))
    }) {
        debt.current = None;
    }
    if debt.current.is_none() {
        let Some(fact) = data
            .prayers()
            .iter()
            .find(|fact| debt.owned.contains(fact.varp))
        else {
            bot.combat_prayer_off = None;
            return;
        };
        debt.current = Some(WalkGuardOff {
            component: fact.button_com,
            admitted_tick: debt.admitted_tick,
            nav_defer_tick: debt.admitted_tick,
            awaiting_on: debt.awaiting_on.contains(fact.varp),
            off_tick: None,
            fallback_component: None,
            start_at_first_pump: false,
            retried: false,
        });
    }
    let off = debt.current.as_mut().expect("selected owed prayer");
    if !finish_prayer_off(driver, snapshot, off, account) {
        if let Some(fact) = data
            .prayers()
            .iter()
            .find(|fact| fact.button_com == off.component)
        {
            debt.owned.remove(fact.varp);
        }
        debt.current = None;
        if debt.owned.is_empty() {
            bot.combat_prayer_off = None;
        }
    }
}

pub(crate) fn finish_walk_guard<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    account: Option<&str>,
) {
    if let Some(off) = bot.walk_guard_off.as_mut() {
        if !finish_prayer_off(driver, snapshot, off, account) {
            bot.walk_guard_off = None;
        }
    }
}

fn prayer_cleanup_data(
    revision: api::selected::ClientRevision,
) -> Option<Arc<api::game_data::SelectedGameData>> {
    // Preserve legacy cleanup for 274/289 drivers and recording stubs.
    api::game_data::for_revision(if revision.is_377() {
        revision
    } else {
        api::selected::ClientRevision::R289
    })
    .ok()
}

#[test]
fn prayer_cleanup_selects_377_without_changing_legacy_drivers() {
    use api::selected::ClientRevision;
    let has_local_377_data = script::native::has_local_game_data_for_test(ClientRevision::R377);
    let has_local_legacy_data = api::test_support::game_data_available();
    for revision in [
        ClientRevision::R274,
        ClientRevision::R289,
        ClientRevision::R377,
    ] {
        if revision.is_377() && !has_local_377_data {
            continue;
        }
        if !revision.is_377() && !has_local_legacy_data {
            continue;
        }
        let data = prayer_cleanup_data(revision).expect("cleanup prayer facts");
        assert_eq!(data.revision(), if revision.is_377() { 377 } else { 289 });
    }
}

fn prayer_varp_value(
    snapshot: &GameSnapshot,
    component: i32,
    revision: api::selected::ClientRevision,
) -> Option<i32> {
    if !snapshot.ingame() || snapshot.scene_state() != 2 {
        return None;
    }
    let data = prayer_cleanup_data(revision)?;
    let fact = data
        .prayers()
        .iter()
        .find(|fact| fact.button_com == component)?;
    snapshot
        .varps()
        .iter()
        .find(|row| row.index == fact.varp)
        .map(|row| row.value)
}

fn log_prayer_off_drop(off: &WalkGuardOff, account: Option<&str>, reason: &'static str) {
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Warn,
        slot = account.unwrap_or(""),
        "prayer cleanup drops protect debt component={} awaiting_on={} retry={} reason={}",
        off.component,
        off.awaiting_on,
        off.retried,
        reason
    );
}

fn finish_prayer_off(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    off: &mut WalkGuardOff,
    account: Option<&str>,
) -> bool {
    let tick = snapshot.tick() as u16;
    // Death deactivates all prayers on the server, and a disconnected session
    // cannot admit a click. Session reset discards its temporary-varp debt.
    if snapshot
        .stats()
        .iter()
        .any(|stat| stat.index == 3 && stat.effective == 0)
    {
        return false;
    }
    if off.start_at_first_pump {
        off.admitted_tick = tick;
        off.nav_defer_tick = tick;
        off.start_at_first_pump = false;
    }
    let mut age = elapsed(tick, off.admitted_tick);
    let mut value = prayer_varp_value(snapshot, off.component, driver.revision());
    if value == Some(0) && !off.awaiting_on {
        return false;
    }
    // An enable first seen after its admission window cannot safely be
    // attributed to this walk: a user may have raised it in the meantime.
    let expired_enable = off.awaiting_on
        && (age > GUARD_PRAYER_WINDOW_TICKS
            || (age == GUARD_PRAYER_WINDOW_TICKS && value != Some(1)));
    if expired_enable {
        if let Some(fallback_component) = off.fallback_component.filter(|_| value != Some(1)) {
            if prayer_varp_value(snapshot, fallback_component, driver.revision()) == Some(1) {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Warn,
                    slot = account.unwrap_or(""),
                    "walk guard retires owned fallback component={} after dropped switch component={}",
                    fallback_component,
                    off.component
                );
                off.component = fallback_component;
                off.fallback_component = None;
                off.admitted_tick = tick;
                off.start_at_first_pump = false;
                off.awaiting_on = false;
                off.off_tick = None;
                off.retried = false;
                age = 0;
                value = Some(1);
            } else {
                log_prayer_off_drop(
                    off,
                    account,
                    "enable not observed within 3 ticks; owned fallback not observed on",
                );
                return false;
            }
        } else {
            log_prayer_off_drop(off, account, "enable not observed within 3 ticks");
            return false;
        }
    }
    let off_age = off.off_tick.map(|sent| elapsed(tick, sent));
    let expired_off = off_age.is_some_and(|age| {
        age >= GUARD_PRAYER_WINDOW_TICKS * 2
            || (age >= GUARD_PRAYER_WINDOW_TICKS && value.is_none())
    });
    if expired_off {
        log_prayer_off_drop(off, account, "off not observed within bounded retry window");
        return false;
    }
    if value != Some(1) {
        if !off.awaiting_on && off.off_tick.is_none() && age >= GUARD_PRAYER_WINDOW_TICKS {
            log_prayer_off_drop(
                off,
                account,
                "owned protect varp unavailable within cleanup window",
            );
            return false;
        }
        return true;
    }
    off.awaiting_on = false;
    off.fallback_component = None;
    if let Some(age) = off_age {
        if age < GUARD_PRAYER_WINDOW_TICKS || off.retried {
            return true;
        }
        // One bounded retry, only while this exact protect is still observed
        // on. A refusal also spends the retry, never an unbounded send loop.
        off.retried = true;
    }
    if apply_guard_op(
        driver,
        snapshot,
        &GuardOp::IfButton {
            component: off.component,
        },
        account,
    ) {
        off.off_tick.get_or_insert(tick);
    } else if off.off_tick.is_none() && age >= GUARD_PRAYER_WINDOW_TICKS {
        log_prayer_off_drop(off, account, "off click refused within cleanup window");
        return false;
    }
    true
}

/// Standalone upkeep for Guardian Fight and compat's explicit guards.
pub(crate) fn tick_walk_guard(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    guard: &mut Option<script::combat::WalkGuard>,
    condition: Option<&BotCondition>,
    account: Option<&str>,
    cure_policy: script::survival::CurePoison,
) -> Option<GuardOp> {
    let guard = guard.as_mut()?;
    let view = guard_view(snapshot);
    let op = guard.tick(&view, condition, cure_policy)?;
    if apply_guard_op(driver, snapshot, &op, account) {
        guard.admitted(&op, &view);
    }
    Some(op)
}

#[derive(Debug, Clone, Copy)]
enum GuardOwner {
    Script,
    Manual,
}

struct GuardDispatch<'a> {
    name: &'a str,
    generation: u64,
    owner: GuardOwner,
    condition: Option<&'a BotCondition>,
    cure_policy: script::survival::CurePoison,
    route: Option<NetRoute<'a>>,
    input: WalkInput,
}

fn tick_net_walk_guard(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    guard: &mut script::combat::WalkGuard,
    dispatch: GuardDispatch<'_>,
) -> Option<WalkObservation> {
    let view = guard_view(snapshot);
    let GuardDispatch {
        name,
        generation,
        owner,
        condition,
        cure_policy,
        route,
        input,
    } = dispatch;
    let observation = guard.tick_walk(&view, condition, cure_policy, route, input)?;
    let eat_floor = observation.risk.as_ref().map_or(0, |risk| risk.eat_floor);
    if observation.poison_changed {
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Info,
            slot = name,
            "walk-net poison generation={} tick={} hp={} eat_floor={} poison={}",
            generation,
            snapshot.tick(),
            observation.hp,
            eat_floor,
            observation.poison_fire,
        );
    }
    if let Some(floor) = observation
        .risk
        .as_ref()
        .and_then(|risk| risk.fire_floor)
        .filter(|_| observation.would_fire)
    {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Warn,
            slot = name,
            "walk-net would-fire generation={} tick={} at={:?} hp={} floor={} eat_floor={} poison={} owner={:?} reason=EscapeDisabled",
            generation, snapshot.tick(), snapshot.tile(), observation.hp, floor, eat_floor,
            observation.poison_fire, owner,
        );
    }
    if let Some(op) = observation.op.as_ref() {
        if apply_guard_op(driver, snapshot, op, Some(name)) {
            guard.admitted(op, &view);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Info,
                slot = name,
                "walk-net upkeep generation={} tick={} at={:?} hp={} eat_floor={} poison={} owner={:?} op={:?}",
                generation, snapshot.tick(), snapshot.tile(), observation.hp, eat_floor,
                observation.poison_fire, owner, op,
            );
        }
    }
    Some(observation)
}

fn net_route<'a>(
    world: Option<&'a NavWorld>,
    legacy: Option<&'a Route>,
    compact: Option<&'a crate::walk_plan::RoutePath>,
    assessment: Option<&'a script::combat::risk::RouteAssessment>,
    generation: u64,
) -> Option<NetRoute<'a>> {
    let assessment = assessment.filter(|assessment| assessment.generation == generation)?;
    let world = world?;
    let path = crate::admission::retained_bot_route_view(legacy, compact, world)?;
    let zones = nav_planner::producer::zones_view(world).ok().flatten()?;
    let wilderness = nav_planner::producer::wilderness_view(world).ok()?;
    Some(NetRoute {
        path,
        assessment,
        zones,
        wilderness,
    })
}

fn teleport_owns_input(traveller: &Traveller) -> bool {
    traveller.current_wait_status().is_some_and(|(wait, _, _)| {
        wait == TravelWaitReason::Transport(nav_planner::transport::TransportKind::Teleport)
    })
}

fn slot_teleport_owns_input(bot: &NavBot) -> bool {
    teleport_owns_input(&bot.traveller)
        || bot.manual_guard_generation.is_some_and(|generation| {
            bot.manual_arm
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
                .is_some_and(|arm| {
                    let arm = arm.lock().expect("manual walk arm mutex poisoned");
                    arm.route_generation == generation && teleport_owns_input(&arm.traveller)
                })
        })
}

fn guard_owns_input(bot: &NavBot, tick: u16) -> bool {
    bot.walk_guard
        .as_ref()
        .is_some_and(|guard| guard.blocks_follow(tick))
}

fn observe_slot_walk_guard(
    world: Option<&NavWorld>,
    admission: &crate::admission::Admission,
    may_protect: bool,
    protected_items: Option<Arc<[script::combat::FoodReserve]>>,
) -> Option<script::combat::WalkGuard> {
    let tables = match world {
        Some(world) => crate::admission::combat_tables_for_estimate(world),
        None => script::combat::guard::shared_tables().ok(),
    }?;
    let may_eat = super::walk_permissions::walk_may_eat_at_net_line(
        admission.decision,
        admission.allow.food,
        admission.compat_v1,
    );
    Some(script::combat::WalkGuard::observer(
        tables,
        may_eat,
        may_protect,
        protected_items,
    ))
}

/// WalkTo uses the slot's guard, never the temporary NavBot used to adapt
/// manual bank/follow state. Its input decision precedes the frontend pump.
pub(crate) fn step_manual_walk_guard(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    arm: &crate::WalkArm,
    world: Option<&NavWorld>,
    name: &str,
    observe_only: bool,
) -> Option<WalkObservation> {
    if arm.route.is_none() && arm.bank_fetch.is_none() && !arm.admission_pending {
        if bot.manual_guard_generation.is_some() {
            owe_walk_guard_off(bot);
        }
        return None;
    }
    let admission = arm.admission.as_deref()?;
    let generation = arm.route_generation;
    if bot.manual_guard_generation != Some(generation) || bot.walk_guard.is_none() {
        let guard = observe_slot_walk_guard(world, admission, admission.allow.prayer, None)?;
        owe_walk_guard_off(bot);
        bot.walk_guard = Some(guard);
        bot.manual_guard_generation = Some(generation);
    }
    let input = if observe_only
        || teleport_owns_input(&arm.traveller)
        || admission.escape.is_some_and(crate::admission::escape_live)
    {
        WalkInput::ObserveOnly
    } else {
        WalkInput::Upkeep {
            raise_prayer: bot.walk_guard_off.is_none() && bot.combat_prayer_off.is_none(),
        }
    };
    tick_net_walk_guard(
        driver,
        snapshot,
        bot.walk_guard.as_mut()?,
        GuardDispatch {
            name,
            generation,
            owner: GuardOwner::Manual,
            condition: bot
                .condition
                .current()
                .filter(|fact| fact.tick == snapshot.tick()),
            cure_policy: bot.cure_poison,
            route: net_route(
                world,
                arm.route.as_deref(),
                None,
                arm.assessment.as_deref(),
                generation,
            ),
            input,
        },
    )
}

/// Script work can be admitted before any route is published. Neither this
/// proof nor upkeep depends on the route worker or bank fetch making progress.
pub(crate) fn step_script_walk_guard(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    name: &str,
    observe_only: bool,
) -> Option<WalkObservation> {
    if !bot.walk_observation_active()
        || bot.admission.as_deref()?.compat_v1
        || bot.native_walk.as_ref().is_some_and(|owner| !owner.live())
    {
        return None;
    }
    if bot.manual_guard_generation.is_some() {
        owe_walk_guard_off(bot);
    }
    let admission = bot.admission.as_deref()?;
    if bot.walk_guard.is_none() {
        bot.walk_guard =
            observe_slot_walk_guard(world, admission, false, bot.walk_protected_items.clone());
    }
    let input_held = observe_only
        || teleport_owns_input(&bot.traveller)
        || admission.escape.is_some_and(crate::admission::escape_live);
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    let input_held = input_held
        // A File walk is only authorized to emit its audited follow inputs.
        || bot.file_walk.as_ref().is_some_and(|trace| trace.request == bot.walk_request_id);
    let input = if input_held {
        WalkInput::ObserveOnly
    } else {
        WalkInput::Upkeep {
            raise_prayer: bot.walk_guard_off.is_none() && bot.combat_prayer_off.is_none(),
        }
    };
    let guard = bot.walk_guard.as_mut()?;
    let observation = tick_net_walk_guard(
        driver,
        snapshot,
        guard,
        GuardDispatch {
            name,
            generation: bot.route_generation,
            owner: GuardOwner::Script,
            condition: bot
                .condition
                .current()
                .filter(|fact| fact.tick == snapshot.tick()),
            cure_policy: bot.cure_poison,
            route: net_route(
                world,
                bot.route.as_deref(),
                bot.compact_route.as_ref(),
                bot.assessment.as_deref(),
                bot.route_generation,
            ),
            input,
        },
    )?;
    record_unprotectable(bot, snapshot.tick(), observation.op.as_ref());
    Some(observation)
}

fn record_unprotectable(bot: &mut NavBot, tick: u32, op: Option<&GuardOp>) {
    if let Some(GuardOp::Unprotectable { protect, reason }) = op {
        if let Some(owner) = bot.native_walk.as_ref().filter(|owner| owner.live()) {
            bot.walk_guard_events.push((
                owner.clone(),
                script::native::WalkEvent {
                    request_id: owner.request_id().get(),
                    evidence: EvidenceStamp {
                        run: owner.run(),
                        tick: u64::from(tick),
                        sequence: u64::from(tick),
                    },
                    kind: script::native::WalkEventKind::Unprotectable { protect: *protect },
                    detail: unprotectable_detail(*protect, *reason),
                },
            ));
        }
    }
}

/// The single takeover seam, called before frontend and script consumers.
/// `hold` freezes automatic follow but never suppresses human intent.
pub(crate) fn take_manual_walk_ownership(
    scripts: &super::ScriptWall,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    frame: crate::SlotFrameInput,
    client_active: bool,
    tick: u64,
    pause_owner: bool,
) -> bool {
    let count = frame.manual_move_count();
    if count == 0 {
        return false;
    }
    let script = super::script_slot(scripts, name);
    let mut slot = script
        .as_ref()
        .map(|slot| slot.lock().expect("slot mutex poisoned"));
    let eligible = client_active
        && slot
            .as_ref()
            .is_some_and(|slot| slot.want_run && slot.state() == script::RunState::Running);
    let live_native_owner = slot.as_ref().is_some_and(|slot| slot.live_native_owner());
    let live_walking_operation = slot
        .as_ref()
        .is_some_and(|slot| slot.live_walking_operation());
    let api_session = slot
        .as_ref()
        .is_some_and(|slot| slot.api_session_takes_manual_input());
    let load_active = slot.as_ref().is_some_and(|slot| slot.surface_active());
    let live_work = eligible
        && (api_session
            || live_walking_operation
            || live_native_owner
            || (pause_owner && load_active));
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
    if !eligible || !(active_walk || live_work) {
        return false;
    }
    let host_walk_facts = [
        bot.route.is_some(),
        bot.compact_route.is_some(),
        bot.has_route(),
        bot.pending_route.is_some(),
        bot.route_ticket.is_some(),
        bot.route_work_pending(),
        bot.bank_fetch.is_some(),
        bot.carried_walk.is_some(),
    ];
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
        live_work,
        active_walk,
        live_native_owner,
        live_walking_operation,
        api_session,
        load_active,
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
        super::hold_script_nav(navs, name, Some(generation));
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

pub(super) fn recovery_walk_idle(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) -> bool {
    let all = navs.lock().expect("navs mutex poisoned");
    let Some(bot) = all.get(name) else {
        return true;
    };
    !bot.route_work_pending() && !bot.has_route()
}

/// The slot handles a watchdog nav action runs against. `state` is the
/// observe frame's gating facts, borrowed.
pub(crate) struct WatchdogNav<'a> {
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) world: &'a Option<Arc<NavWorld>>,
    pub(crate) state: Option<&'a Arc<WorldState>>,
    pub(crate) bank: Option<&'a RwLock<BankMemory>>,
    pub(crate) name: &'a str,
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
            super::script_nav::preserve_recovery_walk_identity(navs, name);
            let arm = ScriptWalkArm {
                here,
                world: world.clone(),
                navs: Arc::clone(navs),
                name: name.to_string(),
                state: state.cloned(),
                bank: super::slot_bank_memory::planner_rows(bank),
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

fn arrived_in_area(snapshot: &GameSnapshot, here: WorldTile, to: WorldTile, radius: i32) -> bool {
    nav_planner::arrival::arrived_in_area(here, to, radius, |tile| {
        let scene = api::query::SceneQuery::new(snapshot.scene(), None);
        scene.contains(tile) && scene.walkable(tile)
    })
}

fn retain_door_crossing(bot: &mut NavBot, crossing: nav_executor::DoorCrossing) {
    // Do not attribute an old route's crossing to a pending retarget.
    if bot.tracks_door_crossing() {
        bot.door_crossing = Some((bot.route_request_id, Arc::new(crossing)));
    }
}

/// The armed walk's route ended (arrived, or frozen `'blocked'`): clear it
/// and publish the settled outcome for the armed request.
fn settle_route_end(bot: &mut NavBot, blocked: bool) {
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
                    super::script_nav::EndedRoute {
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
            let owned = bot.route_request_id == bot.walk_request_id;
            if !owned {
                log_walk_arm_bot(|| {
                    format!(
                        "follow failure of a superseded route route_request_id={} \
                         walk_request_id={} not published",
                        bot.route_request_id, bot.walk_request_id
                    )
                });
            } else if let Some((to, radius, allow_teleports, ..)) = bot.requested_route {
                if bot.armed_outcome_may_publish(bot.walk_request_id) {
                    bot.note_failure(
                        bot.route_generation,
                        bot.walk_request_id,
                        to,
                        radius,
                        allow_teleports,
                    );
                    bot.note_native_follow_failure(&failure);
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
                    bot.note_native_follow_failure(&failure);
                }
            }
            bot.clear_route();
            if walking_stand {
                bot.bank_fetch = None;
            }
        }
        None => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalkWaitReason {
    Traveller(nav_executor::TravelWaitReason),
    Route,
    BankStep,
    WalkGuard,
    CombatPrayerCleanup,
    SlotEscape,
    RandomEventHold,
}

impl WalkWaitReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Traveller(reason) => reason.as_str(),
            Self::Route => "route",
            Self::BankStep => "bank step",
            Self::WalkGuard => "walk guard",
            Self::CombatPrayerCleanup => "combat prayer cleanup",
            Self::SlotEscape => "slot escape",
            Self::RandomEventHold => "random-event hold",
        }
    }
}

struct WalkWaitDetails {
    reason: WalkWaitReason,
    target: Option<WorldTile>,
    target_id: Option<nav_executor::LocId>,
    aim: Option<WorldTile>,
    route_target: Option<WorldTile>,
}

fn walk_wait_details(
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
    let (reason, target, target_id) = if let Some(reason) = override_reason {
        (reason, route_target, None)
    } else if bot.route_work_pending()
        && (!bot.has_route() || bot.route_request_id != bot.walk_request_id)
    {
        (WalkWaitReason::Route, route_target, None)
    } else if let Some((reason, target, target_id)) = traveller_wait {
        (WalkWaitReason::Traveller(reason), target, target_id)
    } else if bot.route_work_pending() || bot.has_route() {
        (WalkWaitReason::Route, route_target, None)
    } else if bot.bank_fetch.is_some() {
        (WalkWaitReason::BankStep, route_target, None)
    } else {
        (WalkWaitReason::Route, route_target, None)
    };
    WalkWaitDetails {
        reason,
        target,
        target_id,
        aim: bot.traveller.current_aim(),
        route_target,
    }
}

fn record_walk_no_progress(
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

fn log_walk_no_progress(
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
fn publish_script_walk(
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

#[cfg(test)]
thread_local! {
    /// A test parks the publishing thread between its navigation read and the
    /// status write, to interleave a Stop at that exact point.
    pub(crate) static BEFORE_PUBLISH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

fn lock_navs<'a>(
    navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
) -> crate::SharedMutexGuard<'a, HashMap<String, NavBot>> {
    #[cfg(test)]
    STEP_NAV_LOCK_COUNT.with(|count| count.set(count.get() + 1));
    navs.lock().expect("navs mutex poisoned")
}

/// Shared host inputs for one `step_nav_bot` tick.
pub(crate) struct NavStepContext<'a> {
    pub(crate) name: &'a str,
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) statuses: &'a Arc<Mutex<Vec<SlotStatus>>>,
    pub(crate) world: Option<&'a Arc<NavWorld>>,
    pub(crate) hold: bool,
    pub(crate) map_members: bool,
}

impl<'a> NavStepContext<'a> {
    fn borrowed_world(&self) -> Option<&'a NavWorld> {
        self.world.map(Arc::as_ref)
    }
}

/// Snapshot of the bot's currently armed route and arrival metadata.
struct ArmedRouteSnapshot {
    armed: Option<(
        WorldTile,
        i32,
        bool,
        bool,
        bool,
        nav_planner::zones::ZoneExempt,
    )>,
    endpoint: Option<WorldTile>,
    loc_id: Option<i32>,
    estimated_geometry: (bool, bool),
    arrival: ArrivalKind,
}

/// Result of evaluating route arrival and live endpoint validity.
struct RouteArrivalCheck {
    endpoint_arrival: Option<bool>,
    estimated_endpoint: bool,
    arrived: bool,
    invalid_endpoint: bool,
}

/// Outcome of refreshing an estimated endpoint before route follow.
enum EndpointRefreshOutcome {
    BotMissing,
    Ready { suppress_follow: bool },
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

fn step_pre_follow_guards<D: Driver>(driver: &mut D, cx: &NavStepContext<'_>) -> bool {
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
        use nav_planner::transport::TransportKind;
        let unsupported = trace.unsupported_continuation
            || bot.bank_fetch.is_some()
            || bot.walk_guard_off.is_some()
            || bot.combat_prayer_off.is_some()
            || bot.slot_escape().is_some()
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
    if step_poison_hold_on_bot(cx.snapshot, bot, cx.borrowed_world(), Some(cx.name)) {
        publish_script_walk(cx.statuses, cx.name, bot.route_destination());
        return true;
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
    if bot.slot_escape().is_some() {
        record_walk_no_progress(
            cx.name,
            bot,
            cx.here,
            cx.snapshot.tick(),
            Some(WalkWaitReason::SlotEscape),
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

fn step_disconnected_or_bank_fetch<D: Driver>(driver: &mut D, cx: &NavStepContext<'_>) -> bool {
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

fn read_armed_route(cx: &NavStepContext<'_>) -> ArmedRouteSnapshot {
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

fn evaluate_route_arrival(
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

fn prepare_endpoint_refresh(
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
        danger: super::walk_permissions::DangerDecision::for_refresh(bot.admission.as_deref()),
    });
    // Keep the live owner and request correlation; only the old
    // endpoint and its Traveller run are replaced by route work.
    bot.traveller.clear();
    bot.clear_route();
    EndpointRefreshOutcome::Ready {
        suppress_follow: true,
    }
}

fn dispatch_endpoint_refresh(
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
        bank: super::slot_bank_memory::planner_rows(bank),
    }
    .refresh_route_in_snapshot(
        cx.snapshot,
        super::script_nav::RouteAsk {
            radius: refresh.radius,
            retarget: true,
            exclusions: refresh.exclusions.as_deref().cloned().unwrap_or_default(),
            authority: refresh.authority,
            loc_id: refresh.loc_id,
            arrival: refresh.arrival,
            compat_tile_intent: refresh.compat_tile_intent,
            ..super::script_nav::RouteAsk::new(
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

fn step_follow_and_publish<D: Driver>(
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

fn follow_bot_route<D: Driver>(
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
        let route_index_limit = bot.poison_hold.as_ref().map(|hold| hold.until_index);
        #[cfg(all(test, feature = "test-support", feature = "live-probe"))]
        let existing_event =
            build_walk_attempt_capture_hook(bot, route, borrowed_world, route_index_limit);
        #[cfg(not(all(test, feature = "test-support", feature = "live-probe")))]
        let existing_event: Option<Box<dyn FnMut(nav_executor::TravelEvent)>> = None;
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
                let mut existing_event = existing_event;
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
                    if let Some(callback) = &mut existing_event {
                        callback(event);
                    }
                }))
            } else {
                existing_event
            };
        #[cfg(not(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        )))]
        let on_event = existing_event;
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
                route_index_limit,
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

#[cfg(all(test, feature = "test-support", feature = "live-probe"))]
fn build_walk_attempt_capture_hook<'a>(
    bot: &NavBot,
    route: &'a crate::walk_plan::RoutePath,
    borrowed_world: Option<&NavWorld>,
    route_index_limit: Option<u16>,
) -> Option<Box<dyn FnMut(nav_executor::TravelEvent) + 'a>> {
    if !is_walk_attempt_capture_active() {
        return None;
    }
    let route_generation = bot.route_generation;
    let route_request_id = bot.route_request_id;
    let walk_request_id = bot.walk_request_id;
    let map_route_generation = bot.map_route_generation;
    let route_destination = route.destination();
    let route_path = borrowed_world
        .and_then(|world| route.view_in(world))
        .and_then(|view| script::combat::risk::RoutePath::new(view).ok());
    Some(Box::new(move |event| {
        let nav_executor::TravelEvent::WalkAttempt {
            tick,
            at,
            aim,
            refusal,
        } = event
        else {
            return;
        };
        let mut aim_route_indices = Vec::new();
        let (route_path_len, aim_index_status) = if let Some(path) = route_path {
            for index in 0..path.len() {
                let Ok(index) = u16::try_from(index) else {
                    break;
                };
                if path.point(index).is_some_and(|point| point.tile == aim) {
                    aim_route_indices.push(index);
                }
            }
            let status = match aim_route_indices.len() {
                0 => "unmatched",
                1 => "unique",
                _ => "ambiguous",
            };
            (Some(path.len()), status)
        } else {
            (None, "route_path_unavailable")
        };
        record_walk_attempt_capture(serde_json::json!({
            "event": "WalkAttempt",
            "tick": tick,
            "at": [at.x, at.z, at.level],
            "aim": [aim.x, aim.z, aim.level],
            "refusal": refusal.map(|reason| format!("{reason:?}")),
            "route_identity": {
                "generation": route_generation,
                "request_id": route_request_id,
                "walk_request_id": walk_request_id,
                "map_route_generation": map_route_generation,
            },
            "route_destination": [
                route_destination.x,
                route_destination.z,
                route_destination.level,
            ],
            "route_index_limit": route_index_limit,
            "route_path_len": route_path_len,
            "aim_route_indices": aim_route_indices,
            "aim_index_status": aim_index_status,
        }));
    }))
}

/// Advance one BankBudget session step on a [`NavBot`]. Walk completes
/// on a standable access tile (never the stand's interact tile) or once
/// a sub-route to that tile is armed for follow; Open is a no-op while
/// the bank is already open+loaded and honors packed booth or NPC access
/// (falling back to another access of the same bank); Withdraw / Withdraw-X /
/// Wear / Close dispatch through [`api::interact::Interactions`] and pop
/// only after the snapshot shows the step landed. Each non-Walk step has a
/// pump budget and does not re-send while the snapshot is unchanged; both
/// live on the session ([`PendingBankFetch::progress`]), so a caller that
/// re-wraps the session every pump (the panel/TUI `WalkArm`) keeps them.
/// Drains completed no-send steps up to the finite queue length plus one
/// rewrite, stopping at the first true wait or emitted effect. Clears the
/// pending session when steps are exhausted, or on a truthful, logged failure.
/// Returns whether the driver was written.
pub(crate) fn step_bank_fetch_on_bot<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
) -> bool {
    let Some(pending) = bot.bank_fetch.as_ref() else {
        return false;
    };
    let Some(_) = pending.steps.front() else {
        bot.bank_fetch = None;
        return false;
    };
    // Each landed step consumes one queued step; Withdraw -> Withdraw-X is
    // the only no-send expansion and needs one extra admission opportunity.
    let drain_limit = pending.steps.len().saturating_add(1);
    for _ in 0..drain_limit {
        let Some(step) = bot
            .bank_fetch
            .as_ref()
            .and_then(|pending| pending.steps.front())
            .cloned()
        else {
            break;
        };
        let (wrote, end) = match step {
            BankStep::Walk { x, z, level } => step_walk(
                snapshot,
                bot,
                world,
                here,
                map_members,
                WorldTile { x, z, level },
            ),
            _ => {
                let pending = bot
                    .bank_fetch
                    .as_mut()
                    .expect("the session holds the front step");
                step_bank_action(driver, snapshot, pending, &step, here, world)
            }
        };
        match end {
            StepEnd::Waiting => return wrote,
            StepEnd::Abort(why) => {
                abort_bank_fetch(bot, why);
                return wrote;
            }
            StepEnd::Landed(how) => {
                log_walk_arm_bot(|| format!("bank_fetch phase done {step:?} {how}"));
                if let Some(pending) = bot.bank_fetch.as_mut() {
                    pending.pop_step();
                }
            }
            StepEnd::Rewritten => {}
        }
    }
    if let Some(pending) = bot.bank_fetch.take_if(|pending| pending.steps.is_empty()) {
        let session_dest = pending.dest;
        log_walk_arm_bot(|| {
            format!("bank_fetch session cleared complete session_dest={session_dest:?}")
        });
        // S2b: the follow resumes the armed post-session route; S5 then finds
        // it again from where the trip left the player when it no longer
        // starts here. Whatever route results is assessed under the live
        // post-session facts and published, as the armed route was.
        bot.install_route_path(pending.final_route.clone());
        resume_final_route(snapshot, bot, world, here, map_members, &pending);
        if let (Some(world), Some(route), Some(mut admission)) = (
            world,
            bot.route_path_for_follow(),
            bot.admission.as_deref().copied(),
        ) {
            admission.input = crate::admission::capture_excluding(
                snapshot,
                map_members,
                bot.condition.current(),
                bot.walk_guard_off.is_some(),
                Some(world),
                bot.walk_protected_items.as_deref().unwrap_or(&[]),
            );
            *bot.admission.as_deref_mut().expect("active admission") = admission;
            bot.assessment = Some(crate::admission::assess_route_path(
                &route, world, &admission,
            ));
            bot.admission_pending = true;
            crate::admission::publish(bot, world, snapshot, map_members, None);
        }
    }
    false
}

/// The post-session route was found at arm time from where the player stood
/// then. A bank trip leaves the player at the bank, which the memory-fed
/// planner may have picked well away from that origin (the bank need not be
/// open, design-bank-snapshot §4 F6), so a route that does not start where
/// the player now stands is found again from here under the live,
/// post-session state. With none, the walk ends truthfully.
fn resume_final_route(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
    pending: &PendingBankFetch,
) {
    let (Some((x, z, level)), Some(world)) = (here, world) else {
        return;
    };
    let from = WorldTile { x, z, level };
    let start = bot
        .route_path_for_follow()
        .and_then(|route| route.first_tile());
    if start == Some(from) {
        return;
    }
    let mut state = world.attach_loc_state(
        WorldState::from_snapshot(snapshot).with_map_members(map_members),
        snapshot,
    );
    // Replan with the exact quest evidence pinned by the admitted route.
    state.quest_evidence = bot
        .route_basis
        .as_ref()
        .and_then(|basis| basis.quest_evidence.clone());
    let opts = FindOptions {
        allow_bank_fetch: false,
        ..pending.opts
    };
    match find_with_avoid(
        &world.collision,
        &world.graph,
        from,
        pending.dest,
        opts,
        &state,
        &pending.avoid,
    ) {
        Ok(route) => {
            log_walk_arm_bot(|| {
                format!(
                    "bank_fetch final route re-found from={from:?} dest={:?}",
                    pending.dest
                )
            });
            bot.poison_hold = None;
            bot.route = Some(Arc::new(route));
            bot.compact_route = None;
        }
        Err(_) => {
            log_walk_arm_bot(|| {
                format!(
                    "bank_fetch abort front=None why=no route from the bank to the destination session_dest={:?}",
                    pending.dest
                )
            });
            bot.clear_route();
        }
    }
    bot.map_route_generation = crate::walk_map::next_map_route_generation();
}

/// How a pump left the front step.
enum StepEnd {
    /// Still waiting for the snapshot to show it (or for the sub-route).
    Waiting,
    /// A no-send step was rewritten into an immediately admissible sequence.
    Rewritten,
    /// The snapshot shows it done; the detail goes in the log.
    Landed(&'static str),
    /// It cannot land: the session ends with this reason.
    Abort(&'static str),
}

/// End the BankBudget session truthfully: log the step it stopped at and
/// why, then clear the session and the route it armed.
fn abort_bank_fetch(bot: &mut NavBot, why: &str) {
    if let Some(pending) = bot.bank_fetch.take() {
        log_walk_arm_bot(|| {
            format!(
                "bank_fetch abort front={:?} why={why} session_dest={:?} remaining={}",
                pending.steps.front(),
                pending.dest,
                pending.steps.len()
            )
        });
    }
    bot.clear_route();
}

/// The Walk step: arrived on an access tile of the planned bank, or a
/// sub-route to it armed for follow, or a fallback to the nearest routable
/// access tile of that bank (the step's dest is rewritten to it).
fn step_walk(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
    dest: WorldTile,
) -> (bool, StepEnd) {
    if walk_arrived(here, dest, world) {
        // A stand follow may have left a stale Traveller run armed against the
        // private route. The next poll belongs to the restored post-session
        // route, so drop that run first.
        bot.traveller.clear();
        let final_route = bot
            .bank_fetch
            .as_ref()
            .map(|pending| pending.final_route.clone());
        if let Some(final_route) = final_route {
            bot.install_route_path(final_route);
        }
        bot.map_route_generation = crate::walk_map::next_map_route_generation();
        return (false, StepEnd::Landed("on-access"));
    }
    if bot.route_destination() == Some(dest) {
        return (false, StepEnd::Waiting);
    }
    let Some(w) = world else {
        return (false, StepEnd::Abort("no nav world to route the walk"));
    };
    let (Some((x, z, level)), Some(pending)) = (here, bot.bank_fetch.as_ref()) else {
        return (false, StepEnd::Waiting);
    };
    let from = WorldTile { x, z, level };
    let mut state = w.attach_loc_state(
        WorldState::from_snapshot(snapshot).with_map_members(map_members),
        snapshot,
    );
    state.quest_evidence = bot
        .route_basis
        .as_ref()
        .and_then(|basis| basis.quest_evidence.clone());
    let opts = FindOptions {
        allow_bank_fetch: false,
        ..pending.opts
    };
    let search = |opts| {
        let fallback = || arm_access_fallback(w, from, dest, opts, &state, &pending.avoid);
        match find_with_avoid(
            &w.collision,
            &w.graph,
            from,
            dest,
            opts,
            &state,
            &pending.avoid,
        ) {
            Ok(route) => crate::RouteOutcome::Routed(route),
            Err(RouteError::BudgetExhausted) => match fallback() {
                Ok(route) => crate::RouteOutcome::Routed(route),
                Err(_) => crate::RouteOutcome::IncompleteSearch {
                    search_result: crate::walk_plan::RouteSearchResultKind::BudgetExhausted {
                        settled: None,
                    },
                },
            },
            Err(RouteError::NoPath) => match fallback() {
                Ok(route) => crate::RouteOutcome::Routed(route),
                Err(_) => crate::RouteOutcome::NoPath,
            },
        }
    };
    let outcome = search(opts);
    let (outcome, assessment, refusal) =
        if let Some(mut admission) = bot.admission.as_deref().copied() {
            admission.input = crate::admission::capture_excluding(
                snapshot,
                map_members,
                bot.condition.current(),
                bot.walk_guard_off.is_some(),
                Some(w),
                bot.walk_protected_items.as_deref().unwrap_or(&[]),
            );
            *bot.admission.as_deref_mut().expect("active admission") = admission;
            let route = match &outcome {
                crate::RouteOutcome::Routed(route) => Some(route),
                crate::RouteOutcome::BankSession { .. } => {
                    unreachable!("bank access search cannot start another session")
                }
                crate::RouteOutcome::IncompleteSearch { .. } | crate::RouteOutcome::NoPath => None,
            };
            let assessment = route.map(|route| crate::admission::assess(route, w, &admission));
            let refusal = assessment
                .as_ref()
                .zip(route)
                .filter(|(assessment, route)| {
                    !crate::admission::permits(route, w, &admission, assessment)
                })
                .map(|(assessment, _)| crate::admission::verdict_refusal(assessment.verdict));
            (outcome, assessment, refusal)
        } else {
            (outcome, None, None)
        };
    bot.assessment = assessment;
    if let crate::RouteOutcome::IncompleteSearch { search_result } = &outcome {
        let refusal = script::native::WalkRefusal::SearchIncomplete {
            nodes_settled: match search_result {
                crate::walk_plan::RouteSearchResultKind::BudgetExhausted { settled } => *settled,
                _ => None,
            },
        };
        log_walk_arm_bot(|| {
            format!("bank access route search_result={search_result} destination={dest:?}")
        });
        crate::admission::refuse(bot, Some(w), dest, refusal);
        return (false, StepEnd::Abort("bank access route search incomplete"));
    }
    if let Some(refusal) = refusal {
        crate::admission::refuse(bot, Some(w), dest, refusal);
        return (false, StepEnd::Abort("bank access route risk refused"));
    }
    let crate::RouteOutcome::Routed(route) = outcome else {
        return (false, StepEnd::Abort("no route to a bank access tile"));
    };
    let reached = route.dest;
    if let Some(BankStep::Walk { x, z, level }) =
        bot.bank_fetch.as_mut().and_then(|p| p.steps.front_mut())
    {
        *x = reached.x;
        *z = reached.z;
        *level = reached.level;
    }
    log_walk_arm_bot(|| format!("bank_fetch Walk armed sub-route dest={reached:?}"));
    bot.poison_hold = None;
    bot.route = Some(Arc::new(route));
    bot.compact_route = None;
    bot.map_route_generation = crate::walk_map::next_map_route_generation();
    bot.admission_pending = bot.assessment.is_some();
    crate::admission::publish(bot, w, snapshot, map_members, None);
    (false, StepEnd::Waiting)
}

/// One pump of a non-Walk step on the session: landed on snapshot
/// evidence, else (unless a send is still in flight) send it, within the
/// step's pump budget.
fn step_bank_action<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    pending: &mut PendingBankFetch,
    step: &BankStep,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
) -> (bool, StepEnd) {
    let bank_open = snapshot.bank_component_id() >= 0;
    let landed = match step {
        BankStep::Open => snapshot.bank_loaded().then_some("loaded"),
        BankStep::Withdraw { id, count } | BankStep::WithdrawXAmount { id, count } => pending
            .progress
            .flight
            .as_ref()
            .is_some_and(|flight| bank_withdrawal_landed(snapshot, flight, *id, *count))
            .then_some("observed bank debit and requested inventory increase"),
        BankStep::WithdrawX { .. } => (pending.progress.flight.is_some()
            && snapshot.count_dialog_open())
        .then_some("amount dialog opened"),
        BankStep::Wear { id } => wearing(snapshot, *id).then_some("observed worn"),
        BankStep::Close => (!bank_open).then_some("observed closed"),
        BankStep::Walk { .. } => unreachable!("Walk steps in step_walk"),
    };
    if let Some(how) = landed {
        return (false, StepEnd::Landed(how));
    }
    // A Withdraw / Wear moves its source before the server's next update
    // shows it arrive, so these refusals hold only until the first send.
    let sent = pending.progress.flight.is_some();
    let refused = match step {
        BankStep::Withdraw { .. }
        | BankStep::WithdrawX { .. }
        | BankStep::WithdrawXAmount { .. }
            if !bank_open =>
        {
            Some("the bank is closed")
        }
        BankStep::WithdrawX { .. } if !sent && snapshot.count_dialog_open() => {
            Some("a count dialog was already open before Withdraw-X")
        }
        BankStep::WithdrawXAmount { .. } if !sent && !snapshot.count_dialog_open() => {
            Some("the Withdraw-X amount dialog is not open")
        }
        BankStep::Withdraw { id, .. }
        | BankStep::WithdrawX { id }
        | BankStep::WithdrawXAmount { id, .. }
            if !sent && !bank_holds(snapshot, *id) =>
        {
            Some("the open bank does not hold the obj")
        }
        BankStep::Wear { id } if !sent && backpack_count(snapshot, *id) < 1 => {
            Some("the obj is not in the backpack")
        }
        _ => None,
    };
    if let Some(why) = refused {
        return (false, StepEnd::Abort(why));
    }
    // A Withdraw planned as the whole stack is settled by the live stack
    // (design-bank-snapshot D3): when the open bank holds another count
    // than the planner's rows (a `Hint` overlay, another client), only the
    // Withdraw-X amount dialog takes exactly `count`, so the step becomes
    // that pair before anything is sent.
    if let BankStep::Withdraw { id, count } = *step {
        if !sent && withdraw_needs_amount_dialog(snapshot, id, count) {
            pending.steps.pop_front();
            pending
                .steps
                .push_front(BankStep::WithdrawXAmount { id, count });
            pending.steps.push_front(BankStep::WithdrawX { id });
            log_walk_arm_bot(|| {
                format!("bank_fetch Withdraw id={id} count={count} settles through Withdraw-X")
            });
            return (false, StepEnd::Rewritten);
        }
    }
    // Open waits while a bank component is up but not yet loaded.
    // A withdrawal stays latched until its bank debit and pack credit arrive.
    // Wear's own bank close is not progress: keep it latched until its obj
    // state changes or the bounded step wait expires.
    let in_flight = pending
        .progress
        .flight
        .as_ref()
        .is_some_and(|flight| flight.matches(snapshot))
        || (matches!(step, BankStep::Open) && snapshot.bank_component_id() != -1)
        || (matches!(step, BankStep::WithdrawXAmount { .. })
            && sent
            && !snapshot.count_dialog_open());
    let wrote = !in_flight && {
        let wrote = match step {
            BankStep::Open => open_bank_at_here(driver, snapshot, here, world),
            BankStep::Withdraw { id, count } => withdraw_fixed_count(driver, snapshot, *id, *count),
            BankStep::WithdrawX { id } => open_withdraw_x(driver, snapshot, *id),
            BankStep::WithdrawXAmount { count, .. } => matches!(
                Interactions::new(snapshot, driver).answer_count(*count),
                SendResult::Sent { .. }
            ),
            BankStep::Wear { id } => {
                let mut ix = Interactions::new(snapshot, driver);
                matches!(ix.wear(*id), SendResult::Sent { .. })
            }
            BankStep::Close => {
                let mut ix = Interactions::new(snapshot, driver);
                matches!(ix.close_modal(), SendResult::Sent { .. })
            }
            BankStep::Walk { .. } => unreachable!("Walk steps in step_walk"),
        };
        if wrote {
            pending.progress.flight = Some(Box::new(BankFetchFlight::of(snapshot, step)));
        }
        log_walk_arm_bot(|| format!("bank_fetch {step:?} sent={wrote}"));
        wrote
    };
    pending.progress.attempts = pending.progress.attempts.saturating_add(1);
    if pending.progress.attempts >= BANK_STEP_ATTEMPTS {
        return (
            wrote,
            StepEnd::Abort("the step did not land within its pump budget"),
        );
    }
    (wrote, StepEnd::Waiting)
}

fn bank_withdrawal_landed(
    snapshot: &GameSnapshot,
    flight: &BankFetchFlight,
    id: i32,
    count: i32,
) -> bool {
    let FlightTarget::Obj {
        id: target_id,
        carried,
        banked,
        bank_packet_generation: Some(sent_bank_packet),
    } = &flight.target
    else {
        return false;
    };
    *target_id == id
        && snapshot.bank_loaded()
        && flight.bank_gen == snapshot.bank_session_generation()
        && flight.bank_com == snapshot.bank_component_id()
        && snapshot
            .bank_snapshot_generation()
            .is_some_and(|generation| generation > *sent_bank_packet)
        && bank_count(snapshot, id) < *banked
        && backpack_count(snapshot, id) >= (*carried).saturating_add(count)
}

/// Whether the open bank's `id` stack gives exactly `count` only through the
/// Withdraw-X amount dialog: no `Withdraw {count}` op and not the whole
/// stack (the kernel's host fill policy, `ops::fill_click_in`).
fn withdraw_needs_amount_dialog(snapshot: &GameSnapshot, id: i32, count: i32) -> bool {
    snapshot
        .bank()
        .iter()
        .find(|item| item.def.id == id)
        .and_then(|item| script::bank::ops::fill_click_in(&item.actions, count, item.count))
        .is_some_and(|(_, needs_amount_dialog)| needs_amount_dialog)
}

fn withdraw_fixed_count<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    id: i32,
    count: i32,
) -> bool {
    let Some(item) = snapshot.bank().iter().find(|item| item.def.id == id) else {
        return false;
    };
    let Some((op, needs_amount_dialog)) =
        script::bank::ops::fill_click_in(&item.actions, count, item.count)
    else {
        return false;
    };
    if needs_amount_dialog {
        return false;
    }
    matches!(
        Interactions::new(snapshot, driver)
            .interact(OpTarget::Item(item), ActionSpec::Operation(op),),
        SendResult::Sent { .. }
    )
}

fn open_withdraw_x<D: Driver>(driver: &mut D, snapshot: &GameSnapshot, id: i32) -> bool {
    let Some(item) = snapshot.bank().iter().find(|item| item.def.id == id) else {
        return false;
    };
    let Some(op) = script::bank::ops::action_op_in(&item.actions, "Withdraw X") else {
        return false;
    };
    matches!(
        Interactions::new(snapshot, driver)
            .interact(OpTarget::Item(item), ActionSpec::Operation(op),),
        SendResult::Sent { .. }
    )
}
/// Whether a latched BankBudget session must freeze [`Traveller::follow`].
/// Walk with the access sub-route armed does **not** freeze; Open /
/// Withdraw / Withdraw-X / Wear / Close do. Mid-session `final_route` is
/// never followed.
pub(crate) fn bank_fetch_freezes_follow(bot: &NavBot) -> bool {
    session_freezes_follow_destination(bot.bank_fetch.as_ref(), bot.route_destination())
}

/// [`bank_fetch_freezes_follow`] over a session and the route armed with
/// it, for an owner that keeps them apart (the panel/TUI `WalkArm`).
pub(crate) fn session_freezes_follow(
    pending: Option<&PendingBankFetch>,
    route: Option<&Route>,
) -> bool {
    session_freezes_follow_destination(pending, route.map(|route| route.dest))
}

pub(crate) fn session_freezes_follow_destination(
    pending: Option<&PendingBankFetch>,
    route: Option<WorldTile>,
) -> bool {
    let Some(pending) = pending else {
        return false;
    };
    match pending.steps.front() {
        Some(BankStep::Walk { x, z, level }) => {
            // Freeze until the access sub-route is armed.
            !route.is_some_and(|route| route.x == *x && route.z == *z && route.level == *level)
        }
        Some(_) => true,
        None => false,
    }
}

fn walk_arrived(here: Option<(i32, i32, i32)>, dest: WorldTile, world: Option<&NavWorld>) -> bool {
    let Some((hx, hz, hl)) = here else {
        return false;
    };
    if (hx, hz, hl) == (dest.x, dest.z, dest.level) {
        return true;
    }
    let Some(world) = world else {
        return false;
    };
    let here_tile = WorldTile {
        x: hx,
        z: hz,
        level: hl,
    };
    world.banks().iter().any(|stand| {
        stand.tile.level == dest.level
            && (stand.tile.x - dest.x)
                .abs()
                .max((stand.tile.z - dest.z).abs())
                <= SAME_BANK
            && is_bank_access(&world.collision, stand, here_tile)
    })
}

fn arm_access_fallback(
    world: &NavWorld,
    from: WorldTile,
    dest: WorldTile,
    opts: FindOptions,
    state: &WorldState,
    avoid: &[nav_planner::router::AvoidRect],
) -> Result<Route, Option<Vec<nav_planner::zones::ZoneKey>>> {
    let mut targets: Vec<WorldTile> = world
        .banks()
        .iter()
        .filter(|stand| {
            stand.tile.level == dest.level
                && (stand.tile.x - dest.x)
                    .abs()
                    .max((stand.tile.z - dest.z).abs())
                    <= SAME_BANK * 2
        })
        .flat_map(|stand| bank_access_tiles(&world.collision, stand))
        .collect();
    if targets.is_empty() {
        targets = world
            .banks()
            .iter()
            .flat_map(|stand| bank_access_tiles(&world.collision, stand))
            .collect();
    }
    if targets.is_empty() {
        return Err(None);
    }
    match find_first_with_avoid(
        &world.collision,
        &world.graph,
        from,
        &targets,
        opts,
        state,
        avoid,
    )
    .into_route()
    {
        Ok(route) => Ok(route),
        Err(RouteError::NoPath) => Err(find_first_blocking_zones(
            &world.collision,
            &world.graph,
            from,
            &targets,
            opts,
            state,
            avoid,
        )
        .filter(|keys| !keys.is_empty())),
        Err(_) => Err(None),
    }
}

impl BankFetchFlight {
    /// Capture the bank session and target facts that a send uses to track progress.
    fn of(snapshot: &GameSnapshot, step: &BankStep) -> Self {
        let target = match *step {
            BankStep::Withdraw { id, .. }
            | BankStep::WithdrawX { id }
            | BankStep::WithdrawXAmount { id, .. } => FlightTarget::Obj {
                id,
                carried: backpack_count(snapshot, id),
                banked: bank_count(snapshot, id),
                bank_packet_generation: snapshot.bank_snapshot_generation(),
            },
            BankStep::Wear { id } => FlightTarget::Wear {
                id,
                carried: inventory_count(snapshot, id),
                worn: wearing(snapshot, id),
            },
            BankStep::Open | BankStep::Close | BankStep::Walk { .. } => FlightTarget::Bank,
        };
        BankFetchFlight {
            bank_gen: snapshot.bank_session_generation(),
            bank_com: snapshot.bank_component_id(),
            target,
        }
    }

    /// Whether the send remains in flight. A withdrawal stays latched in the same
    /// bank session. Wear tracks its inventory target because its own close changes
    /// that session. This comparison makes no per-pump copy.
    fn matches(&self, snapshot: &GameSnapshot) -> bool {
        let bank_matches = matches!(&self.target, FlightTarget::Wear { .. })
            || (self.bank_gen == snapshot.bank_session_generation()
                && self.bank_com == snapshot.bank_component_id());
        bank_matches
            && match &self.target {
                FlightTarget::Bank => true,
                FlightTarget::Obj { .. } => true,
                FlightTarget::Wear { id, carried, worn } => {
                    inventory_count(snapshot, *id) == *carried && wearing(snapshot, *id) == *worn
                }
            }
    }
}

/// The backpack's own rows `(obj id, count)`, one per filled slot. While a
/// bank is open the client shows the pack in the bank's side panel
/// (`bank_side`); otherwise it is the inv tab (`inventory`). Not
/// [`GameSnapshot::inv`]: with no inv tab bound, its fallback reads the
/// first filled TYPE_INV, which need not be the pack.
fn backpack(snapshot: &GameSnapshot) -> impl Iterator<Item = (i32, i32)> + '_ {
    let rows = if snapshot.bank_component_id() >= 0 {
        snapshot.bank_side()
    } else {
        snapshot.inventory()
    };
    rows.iter()
        .filter(|item| item.count >= 1)
        .map(|item| (item.def.id, item.count))
}

/// The obj's total over the backpack's slots (an unstackable obj fills one
/// slot per item).
fn backpack_count(snapshot: &GameSnapshot, id: i32) -> i32 {
    backpack(snapshot)
        .filter(|&(got, _)| got == id)
        .fold(0, |total, (_, n)| total.saturating_add(n))
}

/// The inv-tab rows targeted by `Interactions::wear`. These remain the
/// carried-item observation while the bank-side panel is rebuilt or closed.
fn inventory_count(snapshot: &GameSnapshot, id: i32) -> i32 {
    snapshot
        .inventory()
        .iter()
        .filter(|item| item.def.id == id && item.count >= 1)
        .fold(0, |total, item| total.saturating_add(item.count))
}

fn worn(snapshot: &GameSnapshot) -> impl Iterator<Item = i32> + '_ {
    snapshot
        .equipment()
        .iter()
        .filter(|item| item.count >= 1)
        .map(|item| item.def.id)
}

fn bank_count(snapshot: &GameSnapshot, id: i32) -> i32 {
    snapshot
        .bank()
        .iter()
        .filter(|item| item.def.id == id)
        .fold(0, |total, item| total.saturating_add(item.count))
}

fn bank_holds(snapshot: &GameSnapshot, id: i32) -> bool {
    bank_count(snapshot, id) >= 1
}

fn wearing(snapshot: &GameSnapshot, id: i32) -> bool {
    worn(snapshot).any(|got| got == id)
}
