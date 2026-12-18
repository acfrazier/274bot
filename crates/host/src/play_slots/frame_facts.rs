//! Frame-facts gathering for `SlotFrameRunner`: the condition, readiness,
//! holds, queued input and script/nav facts computed while the nav locks are
//! held, before the frame is dispatched.

use crate::should_emit_tick;
use api::host_log;
use api::hostlog::{Category, Level};
use client_adapter::Client;

use crate::play_login::SessionObservation;
use crate::script_runtime::{
    script_frame, step_manual_walk_guard, take_manual_walk_ownership, ManualGuardFrame,
    ManualTakeover,
};
use crate::{login_readiness, RandomStatus};

use super::catalog::capacity_service_class;
use super::frame::{script_state_builds_nav_facts, take_slot_frame_input};
use super::runner::{FrameFlags, NavStepFacts, SlotFrameRunner};

impl<'a> SlotFrameRunner<'a> {
    /// Observe the frame's condition on the nav bot, stamp the host log tick,
    /// watch debug replies, and publish the catalog/paired facts.
    pub(super) fn observe_condition_and_catalog(
        &mut self,
        status: &RandomStatus,
        session_boundary: bool,
        drain: &crate::DrainResult,
    ) -> api::condition::BotCondition {
        let name = self.ctx.username;
        let condition = {
            let mut navs = self
                .ctx
                .args
                .slot_navs
                .lock()
                .expect("slot_navs mutex poisoned");
            if let Some(bot) = navs.get_mut(name) {
                bot.guard.condition.observe_frame(&self.nav_snapshot, drain);
                bot.guard.condition.published()
            } else {
                api::condition::BotCondition::default()
            }
        };
        api::hostlog::set_tick(self.nav_snapshot.tick());
        self.ctx.debug_replies.observe(name, &self.nav_snapshot);
        #[cfg(not(any(
            test,
            feature = "live-harness",
            feature = "test-support",
            feature = "memory-profile"
        )))]
        let _ = (status, session_boundary);
        #[cfg(any(
            test,
            feature = "live-harness",
            feature = "test-support",
            feature = "memory-profile"
        ))]
        self.publish_catalog_and_paired(status, session_boundary);
        condition
    }

    /// Compute this frame's readiness and advance the welcome state machine.
    pub(super) fn welcome_readiness(
        &mut self,
        c: &mut Client,
        session_boundary: bool,
    ) -> (bool, login_readiness::WelcomeStep) {
        let ready =
            c.ingame() && c.scene_state() == 2 && self.nav_snapshot.local_player().is_some();
        let (welcome_interface_id, visible_welcome_layer) =
            login_readiness::observed_welcome_interfaces(c);
        let welcome_obs = login_readiness::WelcomeObservation {
            session_epoch: self.ctx.session_epoch,
            tick: *self.ctx.script_tick,
            now: std::time::Instant::now(),
            ingame: c.ingame(),
            scene_state: c.scene_state(),
            welcome_interface_id,
            main_modal_id: visible_welcome_layer,
            allow_close: c.ingame() && c.scene_state() == 2 && !session_boundary,
        };
        let welcome_step = self.welcome.step(&welcome_obs, || {
            login_readiness::try_close_client_welcome(&self.nav_snapshot, c)
        });
        if let Some(line) = welcome_step.notice.as_deref() {
            host_log!(stderr; Category::Echo, Level::Info, "{line}");
        }
        (ready, welcome_step)
    }

    /// Reduce readiness, welcome hold, and guardian hold into this frame's
    /// guardian hold and session-ready freeze.
    pub(super) fn holds_and_ready(
        &self,
        flags: &mut FrameFlags,
        status: &RandomStatus,
        welcome_step: &login_readiness::WelcomeStep,
    ) {
        #[cfg(test)]
        let injected_maze_hold =
            self.try_inject_maze_hold(flags.ready, status, flags.session_boundary);
        #[cfg(test)]
        let guardian_hold = status.hold || injected_maze_hold;
        #[cfg(not(test))]
        let guardian_hold = status.hold;
        let session_ready = self
            .ctx
            .args
            .arm
            .update_session_readiness(SessionObservation {
                ready: flags.ready,
                welcome_hold: welcome_step.hold,
                guardian_hold,
                boundary_hold: flags.session_boundary,
            });
        flags.hold = !session_ready || !flags.ready || flags.session_boundary;
        flags.guardian_hold = guardian_hold;
    }

    /// Collect this frame's queued intent before either follow pump or script
    /// dispatch; this is the shared takeover ordering seam.
    pub(super) fn take_frame_input(
        &self,
        name: &str,
        status: &RandomStatus,
        flags: &FrameFlags,
    ) -> (
        super::frame::SlotFrameInput,
        std::collections::VecDeque<crate::play_wires::WireCmd>,
        bool,
    ) {
        let (frame_input, wires) = take_slot_frame_input(
            &self.ctx.args.slot_input,
            name,
            &self.ctx.args.slot_wires,
            flags.hold,
            status,
        );
        #[cfg(feature = "neural-combat")]
        let neural = Some(&*self.ctx.args.slot_neural.hub);
        #[cfg(not(feature = "neural-combat"))]
        let neural = None;
        let took_over = take_manual_walk_ownership(
            &self.ctx.args.slot_scripts,
            &self.ctx.args.slot_navs,
            neural,
            name,
            frame_input,
            ManualTakeover {
                client_active: flags.client_active,
                tick: *self.ctx.script_tick,
                pause_owner: self
                    .ctx
                    .args
                    .slot_manual_abort_pause
                    .load(std::sync::atomic::Ordering::Relaxed),
            },
        );
        (frame_input, wires, took_over)
    }

    /// Publish the Guardian's Fight child state for this frame. When
    /// `pause_owner` paused the slot on manual movement, `slot.pause()` already
    /// revoked the fight child (`FightCancel::Paused`).
    pub(super) fn manual_fight_takeover(
        &self,
        status: &RandomStatus,
        flags: &FrameFlags,
        frame_input: super::frame::SlotFrameInput,
        took_over: bool,
    ) -> bool {
        let manual = frame_input.manual_move_count() > 0;
        self.ctx.args.arm.fight.publish(
            status
                .fight
                .filter(|_| !took_over && !flags.session_boundary),
            flags.client_active
                && !flags.session_boundary
                && !took_over
                && self.ctx.args.arm.guardian_child_ready(flags.ready),
        );
        manual
    }

    /// Publish the capacity service class, then step the manual walk guard and
    /// gather this frame's script/nav facts under the nav lock.
    pub(super) fn step_manual_guard_and_nav_facts(
        &mut self,
        c: &mut Client,
        name: &str,
        flags: &FrameFlags,
        packet_delta: u64,
    ) -> NavStepFacts {
        let frame = script_frame(&self.ctx.args.slot_scripts, name);
        let script_state = frame.state;
        let running = script_state == Some(script::RunState::Running);
        crate::set_service_class(capacity_service_class(
            !c.ingame() || self.ctx.args.arm.login_latched(),
            frame,
        ));
        let nav_facts = script_state_builds_nav_facts(script_state);
        let tick_edge = should_emit_tick(packet_delta);
        let mut manual_guard_observed = false;
        let (nav_owned, nav_armed) = self
            .ctx
            .args
            .slot_navs
            .lock()
            .expect("slot_navs mutex poisoned")
            .get_mut(name)
            .map_or((false, false), |bot| {
                let tick = self.nav_snapshot.tick() as u16;
                let nav_owned = bot.ordinary_movement_owned(tick);
                if tick_edge
                    && !crate::script_runtime::script_movement_owned(script_state)
                    && !bot.walk_observation_active()
                {
                    if let Some(arm) = bot
                        .guard
                        .manual_arm
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade)
                    {
                        let arm = arm.lock().expect("manual walk arm mutex poisoned");
                        bot.guard.cure_poison = self.ctx.args.arm.cure_poison();
                        manual_guard_observed = step_manual_walk_guard(
                            c,
                            bot,
                            ManualGuardFrame {
                                snapshot: &self.nav_snapshot,
                                arm: &arm,
                                world: self.ctx.args.slot_world.as_deref(),
                                name,
                                observe_only: flags.hold || flags.manual,
                            },
                        )
                        .is_some();
                    }
                }
                let manual_input_locked = bot.guard.manual_guard_generation.is_some()
                    && walk_guard_blocks_follow(&bot.guard.walk_guard, tick);
                (
                    nav_owned || manual_input_locked,
                    bot.has_route() || bot.aux.bank_fetch.is_some(),
                )
            });
        NavStepFacts {
            script_state,
            running,
            nav_facts,
            tick_edge,
            manual_guard_observed,
            nav_owned,
            nav_armed,
        }
    }

    #[cfg(test)]
    fn try_inject_maze_hold(
        &self,
        ready: bool,
        status: &RandomStatus,
        session_boundary: bool,
    ) -> bool {
        let name = self.ctx.username;
        if !(ready
            && !status.hold
            && !session_boundary
            && crate::combat_proof::maze_injection_pending(name))
        {
            return false;
        }
        if !crate::combat_proof::protect_from_melee_active(&self.nav_snapshot) {
            return false;
        }
        match crate::script_slot(&self.ctx.args.slot_scripts, name) {
            Some(slot) => match slot.lock() {
                Ok(mut slot) => {
                    let event = crate::DetectedRandom {
                        kind: crate::RandomKind::Maze,
                        name: "combat-live-proof synthetic Maze hold".to_owned(),
                        ours: true,
                        npc_index: None,
                    };
                    let owner_live_before = crate::combat_proof::maze_attack_owner_live(name);
                    let claim = slot.on_random(&event);
                    let owner_live_after = crate::combat_proof::maze_attack_owner_live(name);
                    crate::combat_proof::record_maze_injection(
                        name,
                        Some(*self.ctx.script_tick),
                        &self.nav_snapshot,
                        claim,
                        owner_live_before,
                        owner_live_after,
                    );
                    true
                }
                Err(_) => {
                    crate::combat_proof::record_maze_injection_failure(
                        name,
                        "script slot mutex poisoned at Maze injection",
                    );
                    false
                }
            },
            None => {
                crate::combat_proof::record_maze_injection_failure(
                    name,
                    "script slot absent at Maze injection",
                );
                false
            }
        }
    }
}

/// Whether the bot's walk guard currently blocks nav follow at `tick`.
fn walk_guard_blocks_follow(walk_guard: &Option<script::combat::WalkGuard>, tick: u16) -> bool {
    walk_guard
        .as_ref()
        .is_some_and(|guard| guard.blocks_follow(tick))
}
