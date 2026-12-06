//! Panel/TUI WalkTo follow pump: BankBudget work first, then the manual route.

use std::sync::Arc;

use api::interact::Driver;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_executor::{TravelOptions, TravelOutcome};
use nav_planner::router::Route;
use nav_planner::world::NavWorld;
use script::native::{HandoverEntry, OuterIdentity, WalkHandover};

use super::{
    bank_stand_route_active, clear_admission, crossing_dialogues, finish_walk_arm_refusal,
    observe_walk_arm_admission, step_walk_arm_bank_fetch, walk_arm_bank_fetch_freezes_follow,
    walk_destination, ManualWalkPrereqContext, WalkArm,
};

/// One frame's inputs to the follow pump, shared by its bank and manual steps.
struct FollowFrame<'a> {
    snapshot: &'a GameSnapshot,
    world: Option<&'a NavWorld>,
    here: (i32, i32, i32),
    map_members: bool,
    slot: Option<&'a str>,
}

/// Panel/TUI WalkTo pump: advance BankBudget work first, then the manual
/// route. The exact traveller outcome is logged before the route is cleared.
/// A successful bank-stand sub-route is internal and therefore never emits a
/// terminal WalkTo receipt; its final route remains the operator's request.
pub fn step_walk_arm_follow<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    arm: &mut WalkArm,
    world: Option<&NavWorld>,
    here: (i32, i32, i32),
    map_members: bool,
    slot: Option<&str>,
) -> bool {
    if world
        .is_some_and(|world| observe_walk_arm_admission(snapshot, arm, world, map_members, slot))
    {
        return true;
    }
    let frame = FollowFrame {
        snapshot,
        world,
        here,
        map_members,
        slot,
    };
    if arm.bank_fetch.is_some() {
        if let Some(ended) = pump_bank_fetch(driver, arm, &frame) {
            return ended;
        }
    }
    drive_manual_route(driver, arm, &frame)
}

/// Advances the BankBudget session for one frame. `Some` ends the frame with
/// that result; `None` lets the manual route follow.
fn pump_bank_fetch<D: Driver>(
    driver: &mut D,
    arm: &mut WalkArm,
    frame: &FollowFrame<'_>,
) -> Option<bool> {
    let walking_stand_before = bank_stand_route_active(arm);
    let bank_destination = walk_destination(arm);
    step_walk_arm_bank_fetch(
        driver,
        frame.snapshot,
        arm,
        frame.world,
        Some(frame.here),
        frame.map_members,
    );
    if walking_stand_before && !bank_stand_route_active(arm) {
        // BankBudget completed its private stand route before the
        // traveller polled that arrival. Discard that private follow
        // state before the operator's final route is resumed.
        arm.traveller.clear();
    }
    if finish_walk_arm_refusal(
        bank_destination,
        frame.snapshot,
        arm,
        frame.slot,
        frame.world.is_none_or(|world| world.graph.zones.is_none()),
    ) {
        return Some(true);
    }
    if arm.bank_fetch.is_none() && arm.route.is_none() {
        arm.traveller.clear();
        if let Some(destination) = bank_destination {
            crate::walk_map::emit_walk_aborted(
                frame.slot,
                destination,
                Some(WorldTile {
                    x: frame.here.0,
                    z: frame.here.1,
                    level: frame.here.2,
                }),
                arm.refusal
                    .as_ref()
                    .and(arm.last_assessment.as_ref())
                    .map_or("BankFetch", |assessment| assessment.reason.as_ref()),
                frame.world.is_some_and(|world| world.graph.zones.is_none()),
            );
        }
        clear_admission(arm);
        return Some(true);
    }
    if walk_arm_bank_fetch_freezes_follow(arm) {
        return Some(false);
    }
    None
}

/// Follows the armed manual route by one traveller step; a route that is
/// still walking after this step stays armed.
fn drive_manual_route<D: Driver>(
    driver: &mut D,
    arm: &mut WalkArm,
    frame: &FollowFrame<'_>,
) -> bool {
    let Some(route) = arm.route.clone() else {
        return false;
    };
    let destination = walk_destination(arm).unwrap_or(route.dest);
    let walking_stand = bank_stand_route_active(arm);
    // The selected revision's staff table, so a spell teleport hop's rune check
    // counts a wielded staff as the content does.
    let spell_data = api::game_data::for_revision(driver.revision()).ok();
    let mut options = TravelOptions {
        staves: spell_data
            .as_deref()
            .map(|data| data as &dyn api::spell_requirements::StaffSupply),
        close_enough: 0,
        teleports: frame
            .world
            .map(|world| nav_planner::transport::GraphView::teleports(&world.graph)),
        edges: frame
            .world
            .map(|world| nav_planner::transport::GraphView::edges(&world.graph)),
        quest_evidence: arm.quest_evidence.as_ref(),
        crossing_dialogues: crossing_dialogues(driver.revision()),
        ..TravelOptions::default()
    };
    if let Some(context) = arm.manual_prereq.as_deref() {
        options.refusal_texts = Arc::clone(&context.content.refusal_texts);
        options.crossing_passes = Arc::clone(&context.content.crossing_passes);
    }
    let outcome =
        arm.traveller
            .follow_shared(driver, frame.snapshot, Arc::clone(&route), &mut options);
    // Release the borrowed route evidence before clearing the arm.
    drop(options);
    if walking_stand && matches!(&outcome, Some(TravelOutcome::Arrived { .. })) {
        arm.route = None;
        return false;
    }
    let Some(outcome) = outcome else {
        return false;
    };
    finish_manual_route(arm, frame, &route, destination, walking_stand, &outcome);
    true
}

/// Ends a manual route after its traveller step: a gate refusal the prereq
/// handover takes is not reported as a terminal walk; any other outcome is.
fn finish_manual_route(
    arm: &mut WalkArm,
    frame: &FollowFrame<'_>,
    route: &Arc<Route>,
    destination: WorldTile,
    walking_stand: bool,
    outcome: &TravelOutcome,
) {
    let leg = if walking_stand || matches!(outcome, TravelOutcome::Arrived { .. }) {
        None
    } else {
        arm.traveller.terminal_leg_index()
    };
    let handed_over = matches!(outcome, TravelOutcome::GateRefused { .. })
        && handover_manual_refusal(&mut arm.manual_prereq, outcome);
    if !handed_over {
        crate::walk_map::emit_walk_terminal(
            frame.slot,
            destination,
            outcome,
            leg,
            route,
            frame.world.is_some_and(|world| world.graph.zones.is_none()),
        );
    }
    if walking_stand {
        arm.bank_fetch = None;
    }
    arm.route = None;
    clear_admission(arm);
}

fn handover_manual_refusal(
    pending: &mut Option<Box<ManualWalkPrereqContext>>,
    outcome: &TravelOutcome,
) -> bool {
    let Some(context) = pending.take().map(|context| *context) else {
        return false;
    };
    let TravelOutcome::GateRefused {
        at,
        leg,
        crossing,
        gates,
        matched,
        ..
    } = outcome
    else {
        return false;
    };
    let Some(observation) = context
        .content
        .refusal_observation(*leg, *crossing, gates, *matched)
    else {
        return false;
    };
    if !context
        .start
        .record_gate_refusal(context.slot.as_ref(), context.route_run, &observation)
    {
        return false;
    }
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        slot = context.slot.as_ref(),
        "prereq refusal-record owner=manual run={:?} leg={} crossing={:?} tick={} sequence={}",
        context.route_run,
        observation.leg,
        observation.crossing,
        observation.fact.observed.tick,
        observation.fact.observed.sequence,
    );
    let intent_seq = match (
        context.handover_enabled
            && (context.outer.prereq_allow.dialogue || context.outer.prereq_allow.quest_start),
        &context.outer.identity,
    ) {
        (true, OuterIdentity::Manual { intent_seq }) => *intent_seq,
        _ => return false,
    };
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        slot = context.slot.as_ref(),
        "prereq handover owner=manual entry=GateRefused run={:?} intent_seq={} leg={} crossing={:?}",
        context.route_run,
        intent_seq,
        leg,
        crossing,
    );
    let handover = WalkHandover {
        outer: context.outer,
        entry: HandoverEntry::GateRefused(observation),
        here: *at,
    };
    context
        .start
        .start_manual_walk_to(context.slot.as_ref(), handover, context.route_run)
        .is_ok()
}
