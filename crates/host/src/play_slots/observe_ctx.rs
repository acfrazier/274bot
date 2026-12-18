use std::collections::VecDeque;
use std::sync::Arc;

use crate::ScriptRunPolicy;
use api::snapshot::GameSnapshot;
use client_adapter::Client;

use crate::play_login::observe_client_session_exit;
use crate::play_wires::{dispatch_wires, WireCmd};
use crate::script_runtime::{
    nav_world_state_for_observe, script_active, script_observe_cached_with_channels,
    slot_arrival_reach, step_nav_bot, step_script_walk_guard, NavBot, ObserveInputs,
    WorldStateNeeds,
};

use super::frame::{nav_step_due, NavStepKey};
use super::runner::ObservePassInput;
use super::session::{end_slot_session, reset_slot_session_boundary, SessionWork};
use super::title::SlotTickBusy;
use super::worker::SlotThreadArgs;

/// Refusals a slot keeps for the operator view before the oldest are dropped.
const MAX_WIRE_REFUSALS: usize = 8;

/// Per-slot references held across frames inside `run_client`.
pub(super) struct SlotObserveCtx<'a> {
    pub(super) args: &'a SlotThreadArgs,
    pub(super) username: &'a str,
    pub(super) slot_canlight: Option<Arc<[u64]>>,
    pub(super) map_members: bool,
    pub(super) script_tick: &'a mut u64,
    pub(super) last_nav_step: Option<NavStepKey>,
    pub(super) last_nav_step_pending_only: Option<NavStepKey>,
    pub(super) nav_world_state_cache: crate::script_runtime::NavWorldStateCache,
    pub(super) session_epoch: u64,
    pub(super) debug_replies: crate::debug_replies::DebugReplies,
}

/// Queued wire commands and checkpoint flags for one wire dispatch pass.
pub(super) struct DispatchWiresInput {
    pub(super) wires: VecDeque<WireCmd>,
    pub(super) exclusive: bool,
    pub(super) nav_facts: bool,
    pub(super) tick_edge: bool,
    pub(super) manual_guard_observed: bool,
}

/// Borrowed snapshot reference matching test-support mutability rules.
#[cfg(feature = "test-support")]
pub(super) type ObserveSnapshotRef<'a> = &'a mut GameSnapshot;
/// Borrowed snapshot reference matching release-build immutability rules.
#[cfg(not(feature = "test-support"))]
pub(super) type ObserveSnapshotRef<'a> = &'a GameSnapshot;

/// Follow-step gating for one dispatch pass: the PLAYER_INFO latch key, the
/// guardian hold/exclusive freeze, and the wait-family evidence flag.
struct NavStepGate {
    key: NavStepKey,
    frozen: bool,
    nav_facts: bool,
}

impl<'a> SlotObserveCtx<'a> {
    pub(super) fn handle_session_boundary(&mut self, c: &mut Client) {
        self.debug_replies = crate::debug_replies::DebugReplies::default();
        self.session_epoch = self.session_epoch.wrapping_add(1);
        self.nav_world_state_cache.clear();
        if c.ingame() {
            self.args
                .arm
                .set_script_active(script_active(&self.args.slot_scripts, self.username));
            reset_slot_session_boundary(
                SessionWork {
                    name: self.username,
                    arm: &self.args.arm,
                    scripts: &self.args.slot_scripts,
                    cheats: &self.args.slot_cheats,
                    wires: &self.args.slot_wires,
                    navs: &self.args.slot_navs,
                    #[cfg(feature = "js")]
                    channels: &self.args.slot_channels,
                },
                self.args.arm.keeps_script_work_after_exit(),
            );
            self.args.slot_bank.session_started();
        } else {
            observe_client_session_exit(c, &self.args.arm);
            crate::script_team::suspend(&self.args.slot_teams, &self.args.arm, self.username);
            end_slot_session(SessionWork {
                name: self.username,
                arm: &self.args.arm,
                scripts: &self.args.slot_scripts,
                cheats: &self.args.slot_cheats,
                wires: &self.args.slot_wires,
                navs: &self.args.slot_navs,
                #[cfg(feature = "js")]
                channels: &self.args.slot_channels,
            });
            self.args.slot_bank.session_ended();
            if let Some(bot) = self
                .args
                .slot_navs
                .lock()
                .expect("slot_navs mutex poisoned")
                .get_mut(self.username)
            {
                bot.guard.condition.session_ended();
            }
        }
        self.last_nav_step = None;
        self.last_nav_step_pending_only = None;
    }

    pub(super) fn run_observe(
        &mut self,
        c: &mut Client,
        nav_snapshot: ObserveSnapshotRef<'_>,
        pass: &ObservePassInput<'_>,
        (tick_edge, evidence_dirty): (bool, bool),
        state: Option<Arc<nav_planner::WorldState>>,
        run_policy: &mut ScriptRunPolicy,
    ) -> crate::script_runtime::ScriptObservation {
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        let file = self.file_dispatch().map(|mut dispatch| {
            dispatch.source = c.decoded_domain_watermark().ok().map(watermark_identifiers);
            dispatch
        });
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        let nav_snapshot = crate::script_runtime::SnapshotArgument::from(
            #[cfg(feature = "test-support")]
            nav_snapshot,
            #[cfg(not(feature = "test-support"))]
            Some(nav_snapshot),
        )
        .with_file(file);
        script_observe_cached_with_channels(
            c,
            #[cfg(any(
                feature = "test-support",
                all(feature = "scenario-luau", feature = "live-harness")
            ))]
            nav_snapshot,
            #[cfg(not(any(
                feature = "test-support",
                all(feature = "scenario-luau", feature = "live-harness")
            )))]
            Some(nav_snapshot),
            ObserveInputs {
                name: self.username,
                up: pass.up,
                tick_edge,
                wait_families_dirty: evidence_dirty,
                tick: *self.script_tick,
                here: pass.here,
                inv: pass.inv,
                state,
                bank_memory: Some(self.args.slot_bank.memory()),
                #[cfg(feature = "js")]
                npc_boxes: pass.npc_boxes,
                obj_names: Some(self.args.slot_obj_names.as_ref()),
                scripts: &self.args.slot_scripts,
                cheats: &self.args.slot_cheats,
                navs: &self.args.slot_navs,
                world: &self.args.slot_world,
                hold: pass.hold,
                guardian_hold: pass.guardian_hold,
                ours: pass.ours,
                guardian_active_event: pass.guardian_active_event,
                canlight: self.slot_canlight.as_deref(),
                slot_input: Some(self.args.slot_input.as_ref()),
                cache: Some(Arc::clone(&self.args.slot_cache)),
                obj_names_arc: Some(Arc::clone(&self.args.slot_obj_names)),
                #[cfg(feature = "js")]
                channels: Some(&self.args.slot_channels),
                #[cfg(feature = "js")]
                channel_world: pass.broker_world,
                run_policy: Some(run_policy),
                debug_replies: Some(&mut self.debug_replies),
                service_arm: Some(self.args.arm.as_ref()),
                teams: Some(self.args.slot_teams.as_ref()),
                statuses: Some(&self.args.slot_statuses),
            },
        )
    }

    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(super) fn file_dispatch(&self) -> Option<crate::scenario_luau::FileDispatch<'a>> {
        let run = self.args.file_scenario.get()?;
        let role = run.role(self.username)?;
        Some(crate::scenario_luau::FileDispatch {
            run,
            role,
            source: None,
        })
    }

    fn record_wire_refusals(&self, refusals: Vec<String>) {
        if refusals.is_empty() {
            return;
        }
        let mut all = self
            .args
            .slot_wire_refusals
            .lock()
            .expect("slot_wire_refusals mutex poisoned");
        let queue = all.entry(self.username.to_owned()).or_default();
        queue.extend(refusals);
        while queue.len() > MAX_WIRE_REFUSALS {
            queue.pop_front();
        }
    }

    pub(super) fn dispatch_wires_and_nav(
        &mut self,
        c: &mut Client,
        nav_snapshot: ObserveSnapshotRef<'_>,
        pass: &ObservePassInput<'_>,
        run_policy: &mut ScriptRunPolicy,
        input: DispatchWiresInput,
    ) {
        let DispatchWiresInput {
            wires,
            exclusive,
            nav_facts,
            tick_edge,
            manual_guard_observed,
        } = input;
        let hold = pass.hold;
        let name = self.username;
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if let Some(file) = self.file_dispatch() {
            if !wires.is_empty() {
                file.role.reject_effect(file.run, "queued wire command");
            }
            if file.role.fenced() {
                return;
            }
        }
        #[cfg(test)]
        record_proof_wires(name, *self.script_tick, nav_snapshot, hold, &wires);
        let observe_only = hold
            || exclusive
            || wires
                .iter()
                .any(|wire| !matches!(wire, WireCmd::Camera { .. }));
        if !wires.is_empty() {
            let refusals = dispatch_wires(c, nav_snapshot, wires.into(), hold);
            self.record_wire_refusals(refusals);
        }
        let nav_key = (c.api_gens().player, pass.here);
        if tick_edge && !manual_guard_observed {
            let mut navs = self
                .args
                .slot_navs
                .lock()
                .expect("slot_navs mutex poisoned");
            if let Some(bot) = navs.get_mut(name) {
                step_script_walk_guard(
                    c,
                    nav_snapshot,
                    bot,
                    self.args.slot_world.as_deref(),
                    name,
                    observe_only,
                );
            }
        }
        let had_route = self
            .args
            .slot_navs
            .lock()
            .expect("slot_navs mutex poisoned")
            .get(name)
            .is_some_and(NavBot::has_route);
        crate::script_runtime::pump_route_work(&self.args.slot_navs, name);
        let has_route_now = self
            .args
            .slot_navs
            .lock()
            .expect("slot_navs mutex poisoned")
            .get(name)
            .is_some_and(NavBot::has_route);
        if !had_route
            && has_route_now
            && !hold
            && !exclusive
            && self.last_nav_step_pending_only == Some(nav_key)
        {
            self.last_nav_step = None;
            self.last_nav_step_pending_only = None;
        }
        self.follow_nav_step(
            c,
            nav_snapshot,
            pass,
            run_policy,
            NavStepGate {
                key: nav_key,
                frozen: hold || exclusive,
                nav_facts,
            },
        );
        #[cfg(any(test, feature = "test-support"))]
        if tick_edge {
            if let Some(observer) = &self.args.post_native_player_info {
                observer(c, name);
            }
        }
    }

    /// Step the armed follow route on this PLAYER_INFO edge, releasing the
    /// pending-only latch when the worker delivered the route on a later
    /// frame of the same tick.
    fn follow_nav_step(
        &mut self,
        c: &mut Client,
        nav_snapshot: ObserveSnapshotRef<'_>,
        pass: &ObservePassInput<'_>,
        run_policy: &mut ScriptRunPolicy,
        gate: NavStepGate,
    ) {
        let name = self.username;
        let mut pending_only_step = false;
        let navs = &self.args.slot_navs;
        if nav_step_due(&mut self.last_nav_step, gate.key, gate.frozen, || {
            Self::nav_route_armed(navs, name, &mut pending_only_step)
        }) {
            self.last_nav_step_pending_only = pending_only_step.then_some(gate.key);
            let before_outcome = self.nav_outcome_seq(name);
            step_nav_bot(
                c,
                crate::script_runtime::NavStepContext {
                    name,
                    here: pass.here,
                    snapshot: nav_snapshot,
                    navs: &self.args.slot_navs,
                    statuses: &self.args.slot_statuses,
                    world: self.args.slot_world.as_ref(),
                    hold: pass.hold,
                    map_members: self.map_members,
                },
                Some(self.args.slot_bank.memory()),
                || {
                    slot_arrival_reach(
                        &self.args.slot_scripts,
                        name,
                        nav_snapshot,
                        pass.here,
                        self.args.slot_world.as_deref(),
                        self.slot_canlight.as_deref(),
                    )
                },
            );
            let after_outcome = self.nav_outcome_seq(name);
            if before_outcome != after_outcome {
                let completion_state = nav_world_state_for_observe(
                    &mut self.nav_world_state_cache,
                    pass.here,
                    nav_snapshot,
                    WorldStateNeeds {
                        script_running: gate.nav_facts,
                        nav_armed: true,
                        map_members: self.map_members,
                    },
                    self.session_epoch,
                );
                let completion = self.run_observe(
                    c,
                    nav_snapshot,
                    pass,
                    (false, false),
                    completion_state,
                    run_policy,
                );
                let ingame = c.ingame();
                c.set_journal_paint_hidden(ingame && completion.journal_paint_hidden);
            }
        }
    }

    /// Whether this slot's nav bot holds an armed action (or only pending
    /// route work, which still permits a step but latches it pending-only).
    fn nav_route_armed(
        navs: &Arc<crate::SharedMutex<std::collections::HashMap<String, NavBot>>>,
        name: &str,
        pending_only: &mut bool,
    ) -> bool {
        navs.lock()
            .expect("slot_navs mutex poisoned")
            .get(name)
            .is_some_and(|b| {
                let action_armed = b.has_route()
                    || b.aux.bank_fetch.is_some()
                    || (b.guard.walk_guard.is_some() && b.guard.manual_guard_generation.is_none())
                    || b.guard.walk_guard_off.is_some()
                    || b.guard.combat_prayer_off.is_some();
                if action_armed {
                    true
                } else if b.route_work_pending() {
                    *pending_only = true;
                    true
                } else {
                    false
                }
            })
    }

    fn nav_outcome_seq(&self, name: &str) -> Option<u64> {
        self.args
            .slot_navs
            .lock()
            .expect("slot_navs mutex poisoned")
            .get(name)
            .map(|bot| bot.outcome.seq)
    }

    pub(super) fn neural_combat_running(&self) -> bool {
        #[cfg(feature = "neural-combat")]
        {
            self.args.slot_neural.hub.is_running(self.username)
        }
        #[cfg(not(feature = "neural-combat"))]
        {
            false
        }
    }

    pub(super) fn slot_requires_tick(&self, busy: SlotTickBusy) -> bool {
        let name = self.username;
        if self.neural_combat_running() {
            return true;
        }
        busy.is_busy()
            || self
                .args
                .slot_cheats
                .lock()
                .expect("slot_cheats mutex poisoned")
                .get(name)
                .is_some_and(|q| !q.is_empty())
            || self
                .args
                .slot_wires
                .lock()
                .expect("slot_wires mutex poisoned")
                .get(name)
                .is_some_and(|q| !q.is_empty())
            || self
                .args
                .slot_navs
                .lock()
                .expect("slot_navs mutex poisoned")
                .get(name)
                .is_some_and(|b| {
                    b.has_route()
                        || b.aux.bank_fetch.is_some()
                        || b.guard.walk_guard_off.is_some()
                        || b.guard.combat_prayer_off.is_some()
                })
    }
}

/// The wires, flags and outcomes the frame's trailing dispatch consumes,
/// bundled to keep the dispatch helper's signature short.
pub(super) struct FrameTail {
    pub(super) wires: VecDeque<WireCmd>,
    pub(super) exclusive: bool,
    pub(super) journal_paint_hidden: bool,
    pub(super) frame_delivered: bool,
    pub(super) nav_facts: bool,
    pub(super) tick_edge: bool,
    pub(super) manual_guard_observed: bool,
    pub(super) running: bool,
}

/// Dispatch this frame's wires and nav through the observe context, then
/// report whether the slot requires another tick. The context and the nav
/// snapshot are passed as disjoint borrows so the caller's `pass_input` —
/// which borrows the nav snapshot — stays valid across the call.
pub(super) fn dispatch_frame_tail(
    ctx: &mut SlotObserveCtx<'_>,
    c: &mut Client,
    nav_snapshot: ObserveSnapshotRef<'_>,
    pass: &ObservePassInput<'_>,
    run_policy: &mut ScriptRunPolicy,
    tail: FrameTail,
) -> bool {
    let ingame = c.ingame();
    c.set_journal_paint_hidden(ingame && tail.journal_paint_hidden);
    ctx.dispatch_wires_and_nav(
        c,
        nav_snapshot,
        pass,
        run_policy,
        DispatchWiresInput {
            wires: tail.wires,
            exclusive: tail.exclusive,
            nav_facts: tail.nav_facts,
            tick_edge: tail.tick_edge,
            manual_guard_observed: tail.manual_guard_observed,
        },
    );
    ctx.slot_requires_tick(SlotTickBusy {
        script_running: tail.running,
        frame_delivered: tail.frame_delivered,
    })
}

#[cfg(test)]
fn record_proof_wires(
    name: &str,
    tick: u64,
    nav_snapshot: &GameSnapshot,
    hold: bool,
    wires: &VecDeque<WireCmd>,
) {
    if !crate::combat_proof::capture_enabled(name) {
        return;
    }
    for wire in wires {
        if !hold || !matches!(wire, WireCmd::Walk { .. }) {
            crate::combat_proof::record_other_request(
                name,
                Some(tick),
                nav_snapshot,
                "play-slot-wire",
                &format!("{wire:?}"),
            );
        }
    }
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
fn watermark_identifiers(
    at: client_adapter::client_types::DecodedDomainWatermark,
) -> (u64, u64, u64) {
    (at.client_session, at.source_serial, at.application_serial)
}
