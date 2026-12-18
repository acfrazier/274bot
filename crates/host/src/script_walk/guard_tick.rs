use super::super::NavBot;
use super::*;
use api::condition::BotCondition;
use api::interact::Driver;
use api::quest_progress::EvidenceStamp;
use api::snapshot::GameSnapshot;
use nav_executor::{TravelWaitReason, Traveller};
use nav_planner::router::Route;
use nav_planner::world::NavWorld;
use script::combat::guard::{GuardRoute, WalkInput, WalkObservation};
use script::combat::GuardOp;
use std::sync::Arc;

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

pub(super) fn tick_followed_walk_guard(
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
    let op = &observation.op;
    if apply_guard_op(driver, snapshot, op, Some(name)) {
        guard.admitted(op, &view);
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Info,
            slot = name,
            "walk-guard upkeep generation={} tick={} at={:?} hp={} poison={} owner={:?} op={:?}",
            generation,
            snapshot.tick(),
            snapshot.tile(),
            observation.hp,
            observation.poison_pulse,
            owner,
            op,
        );
    }
    Some(observation)
}

pub(super) fn guard_route<'a>(
    world: Option<&'a NavWorld>,
    legacy: Option<&'a Route>,
    compact: Option<&'a crate::walk_plan::RoutePath>,
    assessment: Option<&'a script::combat::risk::RouteAssessment>,
    generation: u64,
) -> Option<GuardRoute<'a>> {
    let assessment = assessment.filter(|assessment| assessment.generation == generation)?;
    let world = world?;
    let path = crate::admission::retained_bot_route_view(legacy, compact, world)?;
    Some(GuardRoute { path, assessment })
}

pub(super) fn teleport_owns_input(traveller: &Traveller) -> bool {
    traveller.current_wait_status().is_some_and(|(wait, _, _)| {
        wait == TravelWaitReason::Transport(nav_planner::transport::TransportKind::Teleport)
    })
}

pub(super) fn slot_teleport_owns_input(bot: &NavBot) -> bool {
    teleport_owns_input(&bot.traveller) || manual_arm_teleport_owns_input(bot)
}

/// Whether the manual walk arm of the bot's current guard generation is held
/// in a teleport wait.
fn manual_arm_teleport_owns_input(bot: &NavBot) -> bool {
    let Some(generation) = bot.guard.manual_guard_generation else {
        return false;
    };
    let Some(arm) = bot
        .guard
        .manual_arm
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
    else {
        return false;
    };
    let arm = arm.lock().expect("manual walk arm mutex poisoned");
    arm.route_generation == generation && teleport_owns_input(&arm.traveller)
}

pub(super) fn guard_owns_input(bot: &NavBot, tick: u16) -> bool {
    bot.guard
        .walk_guard
        .as_ref()
        .is_some_and(|guard| guard.blocks_follow(tick))
}

pub(super) fn observe_slot_walk_guard(
    world: Option<&NavWorld>,
    admission: &crate::admission::Admission,
    may_protect: bool,
    protected_items: Option<Arc<[script::combat::FoodReserve]>>,
) -> Option<script::combat::WalkGuard> {
    let tables = match world {
        Some(world) => crate::admission::combat_tables_for_estimate(world),
        None => script::combat::guard::shared_tables().ok(),
    }?;
    let may_eat = super::super::walk_permissions::walk_may_eat(
        admission.decision,
        super::super::walk_permissions::FoodGate {
            allow_food: admission.allow.food,
            compat_v1: admission.compat_v1,
        },
    );
    Some(script::combat::WalkGuard::observer(
        tables,
        script::combat::guard::ObserverUpkeep {
            may_eat,
            may_protect,
        },
        protected_items,
    ))
}

/// The frame a manual walk guard observes: the snapshot, the arm and world it
/// reads, the slot name, and whether it only observes.
pub(crate) struct ManualGuardFrame<'a> {
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) arm: &'a crate::WalkArm,
    pub(crate) world: Option<&'a NavWorld>,
    pub(crate) name: &'a str,
    pub(crate) observe_only: bool,
}

/// WalkTo uses the slot's guard, never the temporary NavBot used to adapt
/// manual bank/follow state. Its input decision precedes the frontend pump.
pub(crate) fn step_manual_walk_guard(
    driver: &mut dyn Driver,
    bot: &mut NavBot,
    frame: ManualGuardFrame<'_>,
) -> Option<WalkObservation> {
    let ManualGuardFrame {
        snapshot,
        arm,
        world,
        name,
        observe_only,
    } = frame;
    if arm.route.is_none() && arm.bank_fetch.is_none() && !arm.admission_pending {
        if bot.guard.manual_guard_generation.is_some() {
            owe_walk_guard_off(bot);
        }
        return None;
    }
    let admission = arm.admission.as_deref()?;
    let generation = arm.route_generation;
    if bot.guard.manual_guard_generation != Some(generation) || bot.guard.walk_guard.is_none() {
        let guard = observe_slot_walk_guard(world, admission, admission.allow.prayer, None)?;
        owe_walk_guard_off(bot);
        bot.guard.walk_guard = Some(guard);
        bot.guard.manual_guard_generation = Some(generation);
    }
    let input = if observe_only || teleport_owns_input(&arm.traveller) {
        WalkInput::ObserveOnly
    } else {
        WalkInput::Upkeep {
            raise_prayer: bot.guard.walk_guard_off.is_none()
                && bot.guard.combat_prayer_off.is_none(),
        }
    };
    tick_followed_walk_guard(
        driver,
        snapshot,
        bot.guard.walk_guard.as_mut()?,
        GuardDispatch {
            name,
            generation,
            owner: GuardOwner::Manual,
            condition: bot
                .guard
                .condition
                .current()
                .filter(|fact| fact.tick == snapshot.tick()),
            cure_policy: bot.guard.cure_poison,
            route: guard_route(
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

/// Script work can be admitted before a route is published. Observed live
/// threats and poison drive upkeep even without a route.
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
    if bot.guard.manual_guard_generation.is_some() {
        owe_walk_guard_off(bot);
    }
    let admission = bot.admission.as_deref()?;
    if bot.guard.walk_guard.is_none() {
        bot.guard.walk_guard =
            observe_slot_walk_guard(world, admission, false, bot.walk_protected_items.clone());
    }
    let input_held = observe_only || teleport_owns_input(&bot.traveller);
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    let input_held = input_held
        || bot
            .file_walk
            .as_ref()
            .is_some_and(|trace| trace.request == bot.walk_request_id);
    let input = if input_held {
        WalkInput::ObserveOnly
    } else {
        WalkInput::Upkeep {
            raise_prayer: bot.guard.walk_guard_off.is_none()
                && bot.guard.combat_prayer_off.is_none(),
        }
    };
    let guard = bot.guard.walk_guard.as_mut()?;
    let observation = tick_followed_walk_guard(
        driver,
        snapshot,
        guard,
        GuardDispatch {
            name,
            generation: bot.route_generation,
            owner: GuardOwner::Script,
            condition: bot
                .guard
                .condition
                .current()
                .filter(|fact| fact.tick == snapshot.tick()),
            cure_policy: bot.guard.cure_poison,
            route: guard_route(
                world,
                bot.route.as_deref(),
                bot.compact_route.as_ref(),
                bot.assessment.as_deref(),
                bot.route_generation,
            ),
            input,
        },
    )?;
    record_unprotectable(bot, snapshot.tick(), Some(&observation.op));
    Some(observation)
}

pub(super) fn record_unprotectable(bot: &mut NavBot, tick: u32, op: Option<&GuardOp>) {
    if let Some(GuardOp::Unprotectable { protect, reason }) = op {
        if let Some(owner) = bot.native_walk.as_ref().filter(|owner| owner.live()) {
            bot.guard.walk_guard_events.push((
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
