use super::super::{reset_script_nav, route_inspect, script_slot};
use super::super::{NavCell, ScriptSlot};
use super::dispatch::dispatch_observed_slot_actions;
#[cfg(feature = "js")]
use super::drain::pump_slot_channels;
use super::drain::{drain_observed_host_interacts, drain_slot_interacts};
use super::frame::{
    retire_run_status, ObserveFrame, ObserveInputs, ObservePassState, ScriptObservation,
    SlotTickInput, SnapshotArgument,
};
use super::native_effects::{
    deliver_native_advice, deliver_native_walk_end, host_completion_changed,
};
use super::queued::dispatch_queued_cheats;
use super::running::{step_guardian_fight_child, tick_running_slot, WorkOracleTickConsumed};
use super::settle::{settle_pending_bank_op, settle_pending_withdraw_x};
#[cfg(test)]
use super::test_hooks::DELAY_ORDERED_DRAIN;
use super::watchdog::{emit_script_debug_logs, step_slot_watchdog, sync_nav_bot_slot_state};
use crate::play_login::SlotArm;
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use script::slot::SeatWalkTerminal;
use script::SlotScript;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[cfg(all(test, feature = "js"))]
#[path = "bank_tests.rs"]
mod bank_tests;

/// Why observe dispatches script work in this frame, and so what the surface
/// does for it. `Tick` has precedence over `Evidence` over `SeatAnswer`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ObserveWake {
    /// A PLAYER_INFO edge: a full game tick.
    Tick,
    /// A changed iface, inv, stat or chat family, or a host result: parked
    /// waits and opted-in rows recheck, with no tick time.
    Evidence,
    /// A native seat answer, or a prompt or terminal the seat published
    /// after the last accepted seat dispatch: the answered consumer polls
    /// and its next prompt or terminal publishes at the same observed tick.
    SeatAnswer,
    /// Nothing to dispatch.
    None,
}

/// The host facts one observe frame reads to choose its wake class.
#[derive(Clone, Copy)]
pub(crate) struct WakeFacts {
    pub(crate) tick_edge: bool,
    pub(crate) tick: u64,
    pub(crate) evidence_dirty: bool,
    pub(crate) host_results_dirty: bool,
    pub(crate) answer_page_owed: bool,
    pub(crate) held: bool,
}

/// The one place that decides a frame's wake class. `held` is every host
/// hold that freezes script work: the slot loop's hold, the prayer cleanup
/// hold and the watchdog's recovery hold. A tick edge posts through a hold,
/// as it always did; an evidence or seat answer wake never does.
pub(crate) fn observe_wake(facts: WakeFacts) -> ObserveWake {
    if facts.tick_edge {
        return ObserveWake::Tick;
    }
    if facts.tick == 0 || facts.held {
        return ObserveWake::None;
    }
    if facts.evidence_dirty || facts.host_results_dirty {
        return ObserveWake::Evidence;
    }
    if facts.answer_page_owed {
        return ObserveWake::SeatAnswer;
    }
    ObserveWake::None
}

pub(crate) fn script_observe_cached_with_channels<'a, S>(
    driver: &mut dyn Driver,
    snapshot: S,
    inputs: ObserveInputs<'_>,
) -> ScriptObservation
where
    S: Into<SnapshotArgument<'a>>,
{
    let mut snapshot = snapshot.into();
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let _ = inputs.guardian_active_event;
    prepare_slot_input(&inputs, driver, &snapshot);
    let cure_poison = inputs
        .service_arm
        .map(SlotArm::cure_poison)
        .unwrap_or_default();
    publish_cure_poison(inputs.nav, cure_poison);
    route_inspect::poll_inspection(inputs.nav);
    let _ = super::super::bank::poll_bank_pick(inputs.nav, inputs.name, Instant::now());
    let frame = ObserveFrame {
        name: inputs.name,
        up: inputs.up,
        tick_edge: inputs.tick_edge,
        wait_families_dirty: inputs.wait_families_dirty,
        tick: inputs.tick,
        here: inputs.here,
        inv: inputs.inv,
        state: inputs.state,
        bank_memory: inputs.bank_memory,
        #[cfg(feature = "js")]
        npc_boxes: inputs.npc_boxes,
        obj_names: inputs.obj_names,
        scripts: inputs.scripts,
        nav: inputs.nav,
        world: inputs.world,
        hold: inputs.hold,
        guardian_hold: inputs.guardian_hold,
        ours: inputs.ours,
        #[cfg(any(feature = "js", feature = "luau"))]
        guardian_active_event: inputs.guardian_active_event,
        canlight: inputs.canlight,
        slot_input: inputs.slot_input,
        cache: inputs.cache,
        obj_names_arc: inputs.obj_names_arc,
        service_arm: inputs.service_arm,
        teams: inputs.teams,
        statuses: inputs.statuses,
        cure_poison,
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        file: snapshot.file,
    };
    let ObserveInputs {
        cheats,
        debug_replies,
        run_policy,
        #[cfg(feature = "js")]
        channels,
        #[cfg(feature = "js")]
        channel_world,
        ..
    } = inputs;
    let observed_slot = script_slot(frame.scripts, frame.name);
    let mut pass = ObservePassState::default();
    observe_locked_slot(
        &frame,
        driver,
        &mut snapshot,
        observed_slot.as_ref(),
        &mut pass,
    );
    if let Some(run_policy) = run_policy {
        run_policy.sync_runtime(pass.policy_runtime_generation);
        run_policy.set_loc_projection_wanted(pass.loc_projection_wanted);
        if let Some(update) = pass.run_policy_update.take() {
            update.apply(run_policy);
        }
        run_policy.observe_script_wait(pass.script_wait, frame.tick);
    }
    if let (Some(teams), Some(arm)) = (frame.teams, frame.service_arm) {
        crate::script_team::sync(
            teams,
            arm,
            frame.name,
            pass.run_state.map(|state| (state, pass.run_generation)),
            !frame.up || frame.hold || frame.guardian_hold,
            &mut pass.interact,
        );
    }
    #[cfg(feature = "js")]
    if let Some(channels) = channels {
        pump_slot_channels(frame.scripts, channels, channel_world, frame.up, &mut pass);
    }
    #[cfg(test)]
    if DELAY_ORDERED_DRAIN.with(|delay| delay.replace(false)) {
        pass.has_native_actions = false;
    }
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    if let Some(early) = scenario_gate(&frame, &snapshot, cheats, &pass) {
        return early;
    }
    if !dispatch_observed_slot_actions(
        &frame,
        driver,
        &mut snapshot,
        observed_slot.as_ref(),
        &mut pass,
    ) {
        return observed(&pass, pass.exclusive);
    }
    dispatch_cheats_after_actions(&frame, driver, &snapshot, cheats, debug_replies, &mut pass);
    observed(&pass, pass.exclusive)
}

fn prepare_slot_input(
    inputs: &ObserveInputs<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
) {
    let Some(inp) = inputs.slot_input else {
        return;
    };
    inp.set_host_consume_allowed(inputs.up && !inputs.hold);
    if let Some(snapshot) = snapshot.read() {
        inp.observe_input_session(driver.revision(), snapshot.gens().session);
    }
    if !inputs.up || inputs.hold || inputs.guardian_hold {
        inp.with_server_ordered_input(|state| state.invalidate_content_expectation());
    }
}

fn publish_cure_poison(nav: &NavCell, cure_poison: script::survival::CurePoison) {
    nav.lock().expect("navs mutex poisoned").guard.cure_poison = cure_poison;
}

fn observed(pass: &ObservePassState, exclusive: bool) -> ScriptObservation {
    ScriptObservation {
        wrote: pass.wrote,
        journal_paint_hidden: pass.journal_paint_hidden,
        exclusive,
    }
}

fn observe_locked_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    observed_slot: Option<&ScriptSlot>,
    pass: &mut ObservePassState,
) {
    let Some(slot) = observed_slot else {
        return;
    };
    let Ok(mut slot) = slot.lock() else {
        return;
    };
    #[cfg(feature = "memory-profile")]
    let consumed_tick = observe_script_slot(frame, driver, snapshot, &mut slot, pass);
    #[cfg(not(feature = "memory-profile"))]
    observe_script_slot(frame, driver, snapshot, &mut slot, pass);
    pass.run_state = Some(slot.state());
    pass.run_generation = slot.runtime_generation();
    #[cfg(feature = "memory-profile")]
    if consumed_tick {
        crate::work_oracle_profile::consume_latest(frame.name, frame.tick);
    }
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
fn scenario_gate(
    frame: &ObserveFrame<'_>,
    snapshot: &SnapshotArgument<'_>,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    pass: &ObservePassState,
) -> Option<ScriptObservation> {
    let (Some(file), Some(snapshot)) = (frame.file, snapshot.read()) else {
        return None;
    };
    file.role.dispatch_calls(file.run, snapshot, file.source);
    if file.role.fenced() {
        return Some(observed(pass, true));
    }
    if cheats
        .lock()
        .expect("scripted cheats lock poisoned")
        .get(frame.name)
        .is_some_and(|rows| !rows.is_empty())
    {
        file.role.reject_effect(file.run, "queued cheat");
        return Some(observed(pass, true));
    }
    None
}

fn dispatch_cheats_after_actions(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    debug_replies: Option<&mut super::super::debug_replies::DebugReplies>,
    pass: &mut ObservePassState,
) {
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    if frame.file.is_none() {
        dispatch_queued_cheats(
            frame,
            driver,
            snapshot,
            cheats,
            debug_replies,
            &mut pass.wrote,
        );
    }
    #[cfg(not(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    )))]
    dispatch_queued_cheats(
        frame,
        driver,
        snapshot,
        cheats,
        debug_replies,
        &mut pass.wrote,
    );
}

/// What the settle phase of one slot observe hands to its tick and post-tick phases.
struct ObservedSlot {
    nav: Option<nav_planner::contract::NavLease>,
    prayer_cleanup_hold: bool,
    recovery_hold: bool,
    host_results_dirty: bool,
    wake: ObserveWake,
}

fn observe_script_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
) -> WorkOracleTickConsumed {
    let phase = settle_observed_slot(frame, driver, snapshot, slot, pass);
    let input = phase.tick_input(frame, pass, None);
    #[cfg(feature = "memory-profile")]
    let work_tick_consumed = run_observed_tick(frame, driver, snapshot, slot, pass, &input);
    #[cfg(not(feature = "memory-profile"))]
    run_observed_tick(frame, driver, snapshot, slot, pass, &input);
    finish_observed_slot(frame, driver, snapshot, slot, pass, phase);
    #[cfg(feature = "memory-profile")]
    {
        work_tick_consumed
    }
    #[cfg(not(feature = "memory-profile"))]
    {}
}

fn settle_observed_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
) -> ObservedSlot {
    let nav = frame
        .world
        .as_ref()
        .and_then(|world| nav_planner::producer::lease(world).ok());
    let bank_selection = prepare_slot_lifecycle(frame, driver, snapshot, slot);
    let prayer_cleanup_hold = apply_prayer_cleanup(frame, driver, snapshot.read(), slot);
    drain_starting_host_interacts(slot, nav.as_ref(), pass);
    emit_script_debug_logs(slot, frame.name);
    if matches!(
        slot.state(),
        script::RunState::Idle | script::RunState::Error
    ) {
        retire_terminal_slot(frame, slot);
    }
    slot.on_is_up(frame.up);
    slot.sync_compiled_clue(script_actions_frozen(frame, snapshot));
    let host_results_dirty = deliver_slot_nav_outcomes(frame, slot, bank_selection);
    pass.slot_work_epoch = Some(slot.work_epoch());
    #[cfg(feature = "js")]
    record_channel_state(slot, pass);
    let host_results_dirty =
        settle_pending_ops(frame, driver, snapshot, slot, pass, host_results_dirty);
    let recovery_hold = slot.watchdog().holds_script_actions();
    let wake = observe_wake(WakeFacts {
        tick_edge: frame.tick_edge,
        tick: frame.tick,
        evidence_dirty: frame.wait_families_dirty,
        host_results_dirty,
        answer_page_owed: slot.seat_answer_owed(),
        held: prayer_cleanup_hold || frame.hold || recovery_hold,
    });
    refresh_walk_permissions(frame, snapshot, slot, pass, wake);
    ObservedSlot {
        nav,
        prayer_cleanup_hold,
        recovery_hold,
        host_results_dirty,
        wake,
    }
}

/// Settle the slot's pending bank op and withdraw-x against this observation, and
/// fold in whether the posted host results changed.
fn settle_pending_ops(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
    host_results_dirty: bool,
) -> bool {
    pass.pending_bank_op_active = settle_pending_bank_op(frame, snapshot.read(), slot);
    pass.pending_withdraw_x_active =
        settle_pending_withdraw_x(frame, driver, snapshot.read(), slot, &mut pass.wrote);
    host_results_dirty | posted_results_changed(slot)
}

/// The slot's walk permissions for this frame, then the bank preferences they
/// refresh when the frame wakes a live slot.
fn refresh_walk_permissions(
    frame: &ObserveFrame<'_>,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
    wake: ObserveWake,
) {
    pass.walk_permissions = slot
        .api_gather_walk_permissions()
        .or_else(|| slot.native_walk_permissions());
    if wake != ObserveWake::None && (slot.surface_active() || slot.native_run().is_some()) {
        refresh_bank_preferences(frame, snapshot, slot, pass.walk_permissions);
    }
}

fn prepare_slot_lifecycle(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
) -> script::native::snapshot_source::BankSelectionInput {
    slot.observe_lifecycle();
    if matches!(
        slot.state(),
        script::RunState::Running | script::RunState::Starting
    ) {
        if let Some(snap) = snapshot.as_mut() {
            driver.ensure_widgets(snap);
        }
    }
    let bank_selection = slot.bank_selection_input();
    let work_scope = slot.work_scope();
    {
        let mut bot = frame
            .nav
            .lock()
            .expect("navigation state mutex is not poisoned");
        bot.work_scope = work_scope;
        bot.quest_context = super::super::script_nav::route_quest_context(slot, frame.tick);
    }
    slot.seat_guardian_hold(frame.guardian_hold);
    slot.observe_player_fix(frame.tick, snapshot.read());
    slot.seat_host_hold(frame.hold && !frame.guardian_hold);
    bank_selection
}

fn drain_starting_host_interacts(
    slot: &mut SlotScript,
    nav: Option<&nav_planner::contract::NavLease>,
    pass: &mut ObservePassState,
) {
    if matches!(
        slot.state(),
        script::RunState::Starting | script::RunState::Paused
    ) && slot.surface_active()
    {
        let (update, queued, _, _) = drain_observed_host_interacts(slot, nav);
        if let Some(update) = update {
            pass.run_policy_update = Some(update);
        }
        slot.restore_host_interacts(queued);
    }
}

fn script_actions_frozen(frame: &ObserveFrame<'_>, snapshot: &SnapshotArgument<'_>) -> bool {
    frame.hold
        || frame.ours
        || !frame.up
        || !snapshot
            .read()
            .is_some_and(|snap| snap.ingame() && snap.scene_state() == 2)
}

#[cfg(feature = "js")]
fn record_channel_state(slot: &SlotScript, pass: &mut ObservePassState) {
    pass.channel_generation = slot.runtime_generation();
    pass.channel_active = slot.surface_active()
        && matches!(
            slot.state(),
            script::RunState::Running | script::RunState::Paused
        );
}

fn posted_results_changed(slot: &SlotScript) -> bool {
    slot.posted_snapshot_facts().is_some_and(|last| {
        last.withdraw_x_result_seq != slot.withdraw_x_result().0
            || last.bank_op_result_seq != slot.bank_op_result().0
    })
}

fn refresh_bank_preferences(
    frame: &ObserveFrame<'_>,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    walk_permissions: Option<script::native::WalkPermissions>,
) {
    let globals = {
        let bot = frame.nav.lock().expect("navs mutex poisoned");
        super::super::walk_permissions::globals_for(Some(&bot))
    };
    let allow_wilderness =
        globals.allow_wilderness || walk_permissions.is_some_and(|bits| bits.allow_wilderness);
    slot.refresh_bank_preferences(snapshot.read(), allow_wilderness);
}

impl ObservedSlot {
    fn tick_input<'a>(
        &'a self,
        frame: &ObserveFrame<'_>,
        pass: &ObservePassState,
        incoming: Option<&'a super::drain::IncomingSeats>,
    ) -> SlotTickInput<'a> {
        SlotTickInput {
            #[cfg(any(feature = "js", feature = "luau"))]
            incoming,
            wake: if incoming.is_some() {
                ObserveWake::SeatAnswer
            } else {
                self.wake
            },
            isolate_hold: frame.hold || self.recovery_hold || self.prayer_cleanup_hold,
            walk_permissions: pass.walk_permissions,
            nav: self.nav.as_ref(),
        }
    }
}

fn run_observed_tick(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
    tick_input: &SlotTickInput<'_>,
) -> WorkOracleTickConsumed {
    if tick_input.wake == ObserveWake::None || slot.state() != script::RunState::Running {
        return WorkOracleTickConsumed::default();
    }
    #[cfg(feature = "memory-profile")]
    {
        let observer_consumed = tick_running_slot(
            frame,
            driver,
            snapshot.read(),
            slot,
            tick_input,
            &mut pass.wrote,
        );
        frame.tick_edge && !tick_input.isolate_hold && !frame.ours && observer_consumed
    }
    #[cfg(not(feature = "memory-profile"))]
    tick_running_slot(
        frame,
        driver,
        snapshot.read(),
        slot,
        tick_input,
        &mut pass.wrote,
    );
}

fn finish_observed_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
    phase: ObservedSlot,
) {
    pass.child_rows = step_guardian_fight_child(
        frame,
        driver,
        snapshot.read(),
        slot,
        phase.host_results_dirty,
        &mut pass.wrote,
    );
    sync_nav_bot_slot_state(frame, slot, false);
    emit_script_debug_logs(slot, frame.name);
    if slot.surface_active() && slot.state() != script::RunState::Running {
        slot.retain_held_seat_batches();
    }
    let journal_wall_now = step_slot_watchdog(frame, snapshot.read(), slot, &mut pass.interact);
    let incoming = drain_slot_interacts(
        frame,
        snapshot.read(),
        slot,
        phase.nav.as_ref(),
        phase.prayer_cleanup_hold,
        pass,
    );
    if (incoming[0].is_some() || slot.bank_input_pending())
        && frame.tick != 0
        && !script_actions_frozen(frame, snapshot)
        && !phase.prayer_cleanup_hold
        && !phase.recovery_hold
        && !slot.watchdog().holds_script_actions()
    {
        if phase.wake == ObserveWake::None {
            refresh_walk_permissions(frame, snapshot, slot, pass, ObserveWake::SeatAnswer);
        }
        let input = phase.tick_input(frame, pass, Some(&incoming));
        run_observed_tick(frame, driver, snapshot, slot, pass, &input);
    }
    record_post_observe(frame, slot, journal_wall_now, pass);
}

fn record_post_observe(
    frame: &ObserveFrame<'_>,
    slot: &mut SlotScript,
    journal_wall_now: Option<Instant>,
    pass: &mut ObservePassState,
) {
    pass.policy_runtime_generation = matches!(
        slot.state(),
        script::RunState::Starting | script::RunState::Running | script::RunState::Paused
    )
    .then_some(slot.runtime_generation());
    pass.loc_projection_wanted = slot.loc_projection_wanted();
    pass.has_native_actions = slot.has_native_actions();
    pass.has_approach_watch = slot.has_approach_watch();
    pass.journal_paint_hidden = journal_wall_now.is_some_and(|now| slot.journal_paint_hidden(now));
    pass.script_wait = slot
        .script_interaction_wait(journal_wall_now.unwrap_or_else(Instant::now), frame.tick)
        .map(|wait| crate::ScriptWait {
            key: wait.key,
            deadline_tick: wait.deadline_tick,
        });
}

fn apply_prayer_cleanup(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
) -> bool {
    let stop_prayers = slot.take_stop_prayer_cleanup();
    let Some(snapshot) = snapshot.filter(|_| frame.up) else {
        return false;
    };
    let mut guard = frame.nav.lock().expect("navs mutex poisoned");
    let bot = &mut *guard;
    if !stop_prayers.is_empty() {
        super::super::script_walk::owe_combat_prayers_off(
            bot,
            stop_prayers,
            snapshot.tick() as u16,
        );
    }
    super::super::script_walk::finish_combat_prayers(driver, snapshot, bot, Some(frame.name));
    bot.guard.combat_prayer_off.is_some()
}

/// Whether the slot's bot has a script walk armed or a compat walk owner.
fn script_walk_live(frame: &ObserveFrame<'_>) -> bool {
    let bot = frame.nav.lock().expect("navs mutex poisoned");
    bot.script_walk_armed() || bot.compat_walk_request_id().is_some()
}

fn retire_terminal_slot(frame: &ObserveFrame<'_>, slot: &mut SlotScript) {
    if let Some(generation) = slot.terminal_lifecycle_generation() {
        if frame
            .nav
            .lock()
            .expect("navs mutex poisoned")
            .compat_walk_request_id()
            .is_some()
        {
            super::super::script_interact::retire_logical_walk(
                Some(slot),
                frame.nav,
                None,
                script::native::WalkEnd::Cancelled,
            );
        }
        if reset_script_nav(frame.nav, Some(generation)) {
            retire_run_status(frame.statuses, frame.name);
        }
    } else if script_walk_live(frame) {
        super::super::script_interact::retire_logical_walk(
            Some(slot),
            frame.nav,
            None,
            script::native::WalkEnd::Cancelled,
        );
        retire_run_status(frame.statuses, frame.name);
    }
}

fn deliver_slot_nav_outcomes(
    frame: &ObserveFrame<'_>,
    slot: &mut SlotScript,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
) -> bool {
    let mut host_results_dirty = false;
    {
        let mut guard = frame.nav.lock().expect("navs mutex poisoned");
        let bot = &mut *guard;
        host_results_dirty |= host_completion_changed(slot, bot, bank_selection);
        let native_terminal = bot
            .native_end
            .as_ref()
            .is_some_and(|(owner, _)| owner.request_id().get() == bot.walk_outcome_request_id)
            || bot.native_walk.as_ref().is_some_and(|owner| {
                owner.live() && owner.request_id().get() == bot.walk_outcome_request_id
            });
        deliver_native_walk_end(slot, bot, frame.tick);
        let compat_handover = super::super::observe_compat_walk(
            slot,
            bot,
            frame
                .here
                .map(|(x, z, level)| api::snapshot::WorldTile { x, z, level }),
            frame.name,
        );
        host_results_dirty |= deliver_native_advice(slot, bot, frame.tick);
        let terminal_request = if compat_handover {
            None
        } else {
            api::identity::RequestId::from_raw(bot.walk_outcome_request_id)
                .filter(|request| {
                    request.get() != bot.walk_request_id
                        || bot.walk_outcome_generation == bot.route_generation
                })
                .map(|request| {
                    if native_terminal {
                        SeatWalkTerminal::Native(request)
                    } else {
                        SeatWalkTerminal::Load(request)
                    }
                })
        };
        host_results_dirty |= slot.observe_walk_outcome(bot.outcome.seq, terminal_request);
    }
    host_results_dirty
}

pub(super) fn bank_session_valid(snapshot: Option<&GameSnapshot>, bank_generation: u64) -> bool {
    snapshot.is_some_and(|snap| {
        snap.bank_component_id() >= 0
            && snap.bank_loaded()
            && snap.bank_session_generation() == bank_generation
    })
}
