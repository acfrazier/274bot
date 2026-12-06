//! The client-cycle machine: one observation rebuilds the snapshot, dispatches the step's send, hops the traveller, and checks the step arm or proof predicate.

use std::time::Instant;

use api::snapshot::GameSnapshot;
use client::client::Client;

use crate::random_episode::RandomEventEpisode;
use crate::{Proof, StepKind};

use super::episode::{LampEpisodeObservation, MazeEpisodeObservation};
use super::receipt::snapshot_tile;
use super::types::Phase;
use super::ScenarioRunner;
use crate::interference::CombatObserver;
use crate::random_episode::Verdict;

impl ScenarioRunner {
    /// One client-cycle observation of `client`: rebuild the snapshot, send
    /// the current step's action if it has not gone out yet, hop the traveller,
    /// and check the step arm / proof predicate. Never sleeps. A seed-completion
    /// client cycle falls through into the run logic, so the send goes out in
    /// the same cycle the seed completes.
    pub fn tick(&mut self, client: &mut Client) {
        self.tick_with_hold(client, false);
    }

    /// Like [`ScenarioRunner::tick`], one client-cycle pump, but skip
    /// `Traveller::follow` while `hold` is set (guardian hold — the armed route stays latched).
    pub fn tick_with_hold(&mut self, client: &mut Client, hold: bool) {
        self.tick_inner(client, hold);
        if matches!(self.phase, Phase::Done) {
            // A follow failure may still be consumed by this poll's remaining
            // checks. Release only after all existing callbacks and evidence.
            self.snapshot = GameSnapshot::new();
        }
    }

    pub(super) fn tick_inner(&mut self, client: &mut Client, hold: bool) {
        if matches!(self.phase, Phase::Done) {
            return;
        }
        let Some(dirty) = self.observation_prelude(client) else {
            return;
        };
        // `snapshot.tick()` advances once per `PLAYER_INFO` (the server's
        // world cycle), never on a client cycle or a dirty snapshot alone.
        // The run total credits every delta in the run block below. The step
        // budget excludes the delta on the poll that first dispatches it.
        // Polls that return before the run block do not count toward a step.
        let observed_game_tick = self.snapshot.tick();
        let game_tick_delta = observed_game_tick.wrapping_sub(self.last_observed_game_tick);
        self.last_observed_game_tick = observed_game_tick;
        if matches!(self.phase, Phase::Cleaning | Phase::Retiring) {
            self.tick_terminal_phase(client);
            return;
        }
        self.prepare_run_state(client);
        let ctx = TickContext {
            hold,
            dirty,
            observed_game_tick,
            game_tick_delta,
        };
        if matches!(self.phase, Phase::Running) && !self.running_block(client, &ctx) {
            return;
        }
        if matches!(self.phase, Phase::Proving) && !self.proving_block(client) {
            return;
        }
        if !matches!(self.phase, Phase::Done | Phase::Cleaning | Phase::Retiring)
            && self.whole_deadline_expired()
        {
            self.deadline_exceeded = true;
            let message = self.whole_deadline_message();
            self.finish_fail(&message);
        }
    }

    /// The terminal-phase dispatch: cleanup for `Cleaning`, table retirement
    /// for `Retiring`.
    fn tick_terminal_phase(&mut self, client: &mut Client) {
        if matches!(self.phase, Phase::Cleaning) {
            self.tick_terminal_cleanup(client);
        } else {
            self.tick_table_retirement();
        }
    }

    /// Rebuild the snapshot, observe the actor/combat/key runs and gate on
    /// their verdicts. `Some(rebuild_dirty)` continues the tick; `None` means
    /// a guard already finished the run.
    fn observation_prelude(&mut self, client: &mut Client) -> Option<bool> {
        self.delta_baselines
            .retain(|baseline| baseline.session == client.gens.session);
        let dirty = self.snapshot.rebuild(client);
        let actor = self.armed_actor();
        let actor_result =
            crate::actor::ActorObserver::observe(self.actor_observer.as_deref_mut(), client, actor);
        CombatObserver::observe(
            self.combat_observer.as_deref_mut(),
            &self.snapshot,
            client.gens.session,
        );
        if let Some(run) = &mut self.key_run {
            if let Err(reason) = run.observe(&self.snapshot, client.gens.session) {
                self.finish_fail(reason);
                return None;
            }
        }
        if !matches!(self.phase, Phase::Cleaning) {
            if let Some(reason) = self
                .combat_observer
                .as_ref()
                .and_then(|observer| observer.invalid_reason())
            {
                self.finish_invalid(reason);
                return None;
            }
        }
        if let Err(reason) = actor_result {
            self.finish_unavailable(reason);
            return None;
        }
        Some(dirty)
    }

    /// Reset off-world state, retry the XP/chat baselines, capture the
    /// first-send delta baselines, track the scene-2 settle instant and
    /// release the seed gate once the mainland landing is complete.
    fn prepare_run_state(&mut self, client: &mut Client) {
        if !self.snapshot.ingame() {
            self.fresh_xp_baseline = None;
            self.fresh_chat_baseline = None;
            self.next_fresh_chat_baseline = None;
            self.delta_baselines.clear();
            self.visited_within = false;
            self.lamp_episode = None;
            self.maze_episode = None;
        }
        self.retry_xp_baselines();
        self.retry_chat_baseline();
        if matches!(self.phase, Phase::Running) && !self.step_sent {
            let wait_arm = self.current_step().wait.arm;
            self.capture_delta_baselines(wait_arm, client.gens.session);
            if matches!(
                self.current_step().kind,
                StepKind::MakeProduct { .. } | StepKind::EnterAmount { .. }
            ) {
                self.capture_delta_baselines(self.scenario.proof, client.gens.session);
            }
        }
        // Scene-settle tracking: the wall-clock instant the scene first
        // held `scene_state == 2`; any drop below 2 (a tele's rebuild)
        // resets it.
        if self.snapshot.scene_state() == 2 {
            if self.scene2_since.is_none() {
                self.scene2_since = Some(Instant::now());
            }
        } else {
            self.scene2_since = None;
        }
        if matches!(self.phase, Phase::Seeding) && self.require_mainland_base {
            let was_ready = self.seed_ready_observed;
            if self.snapshot.ingame() && self.snapshot.scene_state() == 2 {
                self.seed_ready_observed = true;
            }
            // Do not accept an unrelated scene rebuild as the hop. The
            // mainlandAccount tele lands at this exact tile; checking it on
            // a later observation also handles a hop whose rebuild is too
            // fast to expose an intermediate scene_state.
            if was_ready && snapshot_tile(&self.snapshot) == Some(crate::MAINLAND_LANDING) {
                self.seed_arrival_observed = true;
            }
        }
        if matches!(self.phase, Phase::Seeding) && self.seed_done() {
            self.phase = Phase::Running;
            self.begin_step(client.gens.session);
        }
    }

    /// The terminal proof gate: the VarbitEquals step requirement, the proof
    /// hold, and the pass. `false` stops the tick.
    fn proving_block(&mut self, client: &mut Client) -> bool {
        if let Proof::VarbitEquals { id, .. } = self.scenario.proof {
            let requested = self.scenario.steps.iter().any(|step| {
                matches!(
                    &step.kind,
                    StepKind::ObserveVarbit { id: observed } if *observed == id
                )
            });
            if !requested {
                self.finish_fail("terminal VarbitEquals requires an ObserveVarbit step");
                return false;
            }
        }
        let proof_holds = match self.holds_with_client(self.scenario.proof, client) {
            Ok(holds) => holds,
            Err(unavailable) => {
                self.finish_unavailable(&format!(
                    "terminal proof: varbit unavailable: {unavailable:?}"
                ));
                return false;
            }
        };
        if proof_holds {
            self.finish_pass();
        }
        true
    }

    /// One observation of the running step: the settle gate and sustains, the
    /// send dispatch, tick accounting, the window/death guards, the arm
    /// observations, the hold computation and the advance-or-budget verdict.
    /// `false` stops the tick.
    fn running_block(&mut self, client: &mut Client, ctx: &TickContext) -> bool {
        if !self.gate_and_sustains(client, ctx) {
            return false;
        }
        let step_wait_started_this_poll = match self.send_dispatch(client, ctx.observed_game_tick) {
            Some(started) => started,
            None => return false,
        };
        // The dispatch poll's delta predates the dispatch. Later polls count
        // only observed game ticks since the step started.
        if !step_wait_started_this_poll {
            self.game_ticks_waited = self.game_ticks_waited.saturating_add(ctx.game_tick_delta);
        }
        self.total_game_ticks = self.total_game_ticks.saturating_add(ctx.game_tick_delta);
        if ctx.dirty {
            if let Some(window) = self.protect_window.as_mut() {
                window.observe(&self.snapshot);
            }
            self.observe_visited();
        }
        if !self.window_and_death_guards() {
            return false;
        }
        let (arm, budget) = {
            let wait = &self.current_step().wait;
            (wait.arm, wait.budget_ticks)
        };
        let Some(watches) = self.observe_arm_watches(arm, client) else {
            return false;
        };
        let Some(holds) = self.compute_holds(arm, client, ctx, watches.bank_return_ready) else {
            return false;
        };
        self.advance_or_budget(
            arm,
            budget,
            watches.waited_game_ticks,
            holds,
            client.gens.session,
        )
    }

    /// The step send dispatch: fire the nav sustains, send the current step's
    /// action once, start the step wait and re-arm the repeat/DrainDialogs
    /// sends. `Some(step_wait_started_this_poll)` continues the poll; `None`
    /// means the send failed and the run is finished.
    fn send_dispatch(&mut self, client: &mut Client, observed_game_tick: u32) -> Option<bool> {
        let mut step_wait_started_this_poll = false;
        // A `Repeat` step (and the native seed deposit, which re-attempts the
        // same way) sends at most once per observed game tick (one
        // `PLAYER_INFO`). Frontend polls run at the client-cycle rate, so an
        // unguarded repeat floods the engine's per-tick input budget and
        // delays the next step's command behind the repeats. The first send
        // of a step goes out at once (`repeat_sent_game_tick` is `None`).
        let repeat = matches!(
            self.current_step().kind,
            StepKind::Repeat { .. }
                | StepKind::RepeatInteraction { .. }
                | StepKind::NativeSeedDeposit { .. }
        );
        let repeat_ready = !repeat || self.repeat_sent_game_tick != Some(self.snapshot.tick());
        if !self.step_sent && repeat_ready {
            self.fire_nav_step_sustains(client);
            self.log_step(self.dispatch_kind(), None);
            if let Err(msg) = self.send_current(client) {
                self.finish_fail(&format!(
                    "step {} ({}): {msg}",
                    self.step + 1,
                    self.current_step().name
                ));
                return None;
            }
            if !self.step_wait_started {
                self.step_wait_started = true;
                step_wait_started_this_poll = true;
                self.game_ticks_waited = 0;
                if matches!(
                    self.current_step().wait.arm,
                    Proof::GroundItemIdsAbsentNear { .. }
                ) {
                    if let Some(guard) = self.ground_guard.as_mut() {
                        guard.start_tick = observed_game_tick;
                        guard.ticks_waited = 0;
                    }
                }
            }
            if repeat {
                self.repeat_sent_game_tick = Some(self.snapshot.tick());
            }
            // A `DrainDialogs` janitor re-sends every client cycle: it
            // answers whatever `p_choice` dialog is up (the quest-seed
            // prompts) and closes the quest-scroll modals until its arm
            // holds, so the send stays armed — and the step's game-tick
            // budget keeps counting.
            self.step_sent |= !matches!(
                self.current_step().kind,
                StepKind::DrainDialogs { .. }
                    | StepKind::Relog
                    | StepKind::Repeat { .. }
                    | StepKind::RepeatInteraction { .. }
                    | StepKind::NativeSeedDeposit { .. }
            );
            if self.step_sent {
                self.game_ticks_waited = 0;
            }
        }
        Some(step_wait_started_this_poll)
    }

    /// Scene-settle gate, the one-shot engine-speed send, the poll sustains
    /// and the dirty-snapshot route re-pass. `false` skips the rest of the
    /// poll (the scene has not settled, or the speed send failed).
    fn gate_and_sustains(&mut self, client: &mut Client, ctx: &TickContext) -> bool {
        let settled = match self.scene2_since {
            Some(since) => since.elapsed() >= self.scene_settle,
            None => false,
        };
        // Relog is off-world between logout and login; do not hold the
        // scene-2 settle gate or the login never goes out.
        let relog_off_world =
            matches!(self.current_step().kind, StepKind::Relog) && !self.snapshot.ingame();
        if !settled && !relog_off_world {
            return false;
        }
        if !self.engine_speed_sent {
            if let Some(ms) = self.engine_speed_ms {
                // Record the pre-send chat mark before the command: the
                // confirm step accepts only a confirmation newer than it,
                // so a matching line already in the ring is stale.
                self.speed_chat_baseline = Some(crate::quest_fast::chat_baseline(&self.snapshot));
                self.log_step("world-speed", None);
                if let Err(error) = crate::quest_fast::send_tick_speed(client, ms) {
                    self.finish_fail(&error);
                    return false;
                }
                self.log_tick_speed_endpoint(ms);
            }
            self.engine_speed_sent = true;
        }
        self.fire_poll_sustains(client);
        // Guardian hold freezes follow only; sends/arms still run so a route
        // armed under hold resumes when it lifts.
        if ctx.dirty && !ctx.hold {
            self.step_route(client);
        }
        true
    }

    /// The protect-window violation and the death-after-Start guards. `false`
    /// stops the tick.
    fn window_and_death_guards(&mut self) -> bool {
        if let Some(message) = self
            .protect_window
            .as_ref()
            .and_then(|window| window.violation)
        {
            self.finish_fail(&format!(
                "step {} ({}): protect window: {message}",
                self.step + 1,
                self.current_step().name
            ));
            return false;
        }
        if self.death_chat_baseline.is_some_and(|baseline| {
            crate::proof::fresh_chat_contains(
                &self.snapshot,
                baseline,
                crate::random_episode::DEATH_MESSAGE,
            )
        }) {
            self.finish_fail(&format!(
                "step {} ({}): the bot died after Start at {:?}",
                self.step + 1,
                self.current_step().name,
                self.snapshot.tile()
            ));
            return false;
        }
        true
    }

    /// The ground-guard, loot-trip and bank-return watches, the waited-tick
    /// budget input and the relog/Varbit step checks. `None` stops the tick.
    fn observe_arm_watches(&mut self, arm: Proof, client: &mut Client) -> Option<ArmWatches> {
        self.observe_ground_guard(arm);
        if let Err(message) = self.observe_loot_trips(arm) {
            self.finish_fail(&format!(
                "step {} ({}): {message}",
                self.step + 1,
                self.current_step().name
            ));
            return None;
        }
        let bank_return_ready = match self.observe_combat_bank_returns(arm) {
            Ok(ready) => ready,
            Err(message) => {
                self.finish_fail(&format!(
                    "step {} ({}): {message}",
                    self.step + 1,
                    self.current_step().name
                ));
                return None;
            }
        };
        let waited_game_ticks = if matches!(arm, Proof::GroundItemIdsAbsentNear { .. }) {
            self.ground_guard
                .as_ref()
                .map_or(0, |guard| guard.ticks_waited)
        } else {
            self.game_ticks_waited
        };
        if matches!(self.current_step().kind, StepKind::Relog) {
            self.relog_left_session |= !self.snapshot.ingame()
                || self
                    .relog_session
                    .is_some_and(|session| client.gens.session != session);
        }
        if let StepKind::ObserveVarbit { id } = self.current_step().kind {
            if !matches!(arm, Proof::VarbitEquals { id: proof_id, .. } if proof_id == id) {
                self.finish_fail(&format!(
                    "step {} ({}): ObserveVarbit requires a matching VarbitEquals wait arm",
                    self.step + 1,
                    self.current_step().name
                ));
                return None;
            }
        } else if matches!(arm, Proof::VarbitEquals { .. }) {
            self.finish_fail(&format!(
                "step {} ({}): VarbitEquals requires an ObserveVarbit step",
                self.step + 1,
                self.current_step().name
            ));
            return None;
        }
        Some(ArmWatches {
            bank_return_ready,
            waited_game_ticks,
        })
    }

    /// The arm hold, the stall-combat and random-event holds and the native
    /// episode holds. `None` stops the tick.
    fn compute_holds(
        &mut self,
        arm: Proof,
        client: &mut Client,
        ctx: &TickContext,
        bank_return_ready: bool,
    ) -> Option<Holds> {
        let arm_holds = match self.holds_with_client(arm, client) {
            Ok(holds) => holds,
            Err(unavailable) => {
                self.finish_unavailable(&format!(
                    "step {} ({}): varbit unavailable: {unavailable:?}",
                    self.step + 1,
                    self.current_step().name
                ));
                return None;
            }
        };
        let stall_combat_holds = match self.observe_stall_combat(arm_holds) {
            Ok(holds) => holds,
            Err(message) => {
                self.finish_fail(message);
                return None;
            }
        };
        let random_event_holds = match self.observe_random_event(client, ctx.hold) {
            Verdict::Pending => false,
            Verdict::Pass => true,
            Verdict::Fail(message) => {
                self.finish_fail(&format!(
                    "step {} ({}): {message}",
                    self.step + 1,
                    self.current_step().name
                ));
                return None;
            }
            Verdict::Unavailable(message) => {
                self.finish_unavailable(&message);
                return None;
            }
        };
        let native_episode_holds = random_event_holds
            && self.observe_lamp_redemption(ctx.hold).unwrap_or(true)
            && self.observe_maze_completion(ctx.hold).unwrap_or(true)
            && stall_combat_holds
            && bank_return_ready;
        let arm_holds = self.refine_arm_holds(arm, arm_holds);
        Some(Holds {
            native_episode_holds,
            arm_holds,
        })
    }

    /// Refine the arm hold with the step-kind specifics: the key gesture's
    /// release, the await predicate and the relog session latch.
    fn refine_arm_holds(&self, arm: Proof, arm_holds: bool) -> bool {
        match &self.current_step().kind {
            StepKind::KeyGesture { .. } => {
                arm_holds && self.key_run.as_ref().is_some_and(|run| run.released())
            }
            StepKind::Await { ready, .. } => ready(&self.snapshot),
            StepKind::Relog => {
                self.relog_left_session
                    && arm_holds
                    && (arm == Proof::LoggedOut || self.snapshot.ingame())
            }
            _ => arm_holds,
        }
    }

    /// Advance the step when the native episodes and the arm both hold (and a
    /// nav step's follow has terminated), else fail the budget when the waited
    /// game ticks run out. `false` stops the tick.
    fn advance_or_budget(
        &mut self,
        arm: Proof,
        budget: u32,
        waited_game_ticks: u32,
        holds: Holds,
        session: u64,
    ) -> bool {
        if holds.native_episode_holds && holds.arm_holds {
            self.try_advance_step(session);
            return true;
        }
        if waited_game_ticks >= budget {
            let tick_unit = if budget == 1 {
                "game tick"
            } else {
                "game ticks"
            };
            if matches!(arm, Proof::GroundItemIdsAbsentNear { .. }) {
                self.finish_fail(&format!(
                    "fixture interference: step {} ({}): public loot field did not become clean within {budget} observed {tick_unit}",
                    self.step + 1,
                    self.current_step().name,
                ));
                return false;
            }
            let missing = self.budget_missing_summary(arm);
            self.finish_fail(&format!(
                "step {} ({}): {} not seen within {} {}",
                self.step + 1,
                self.current_step().name,
                missing,
                budget,
                tick_unit
            ));
        }
        true
    }

    /// Advance the step when its nav follow has terminated: trace the seed
    /// deposit, fire the shot sink and begin the next step.
    fn try_advance_step(&mut self, session: u64) {
        // A nav step only advances once its follow has terminated: the
        // arm can hold on a snapshot the traveller has not polled yet —
        // the essence-mine entry lands mid-scene-rebuild, the settle gate
        // skips the follow's poll, and the arm alone would advance with
        // the traveller still watching the hop, dropping the session
        // latch (the exit route then fails closed).
        let nav_done = match &self.current_step().kind {
            StepKind::Walk { .. }
            | StepKind::Follow { .. }
            | StepKind::FollowWhen { .. }
            | StepKind::FollowTele { .. } => self.route.is_none(),
            _ => true,
        };
        if !nav_done {
            return;
        }
        if matches!(self.current_step().kind, StepKind::NativeSeedDeposit { .. }) {
            self.trace_seed_deposit("ProofObserved");
        }
        if let StepKind::Shot { label } = self.current_step().kind {
            if let Some(sink) = self.shot_sink.as_mut() {
                sink(label, &self.snapshot);
            }
        }
        self.advance_step(session);
    }

    /// The first non-empty episode summary naming what the budget ran out
    /// waiting for.
    fn budget_missing_summary(&self, arm: Proof) -> String {
        if let Some(lamp) = self.lamp_episode.as_ref() {
            return LampEpisodeObservation::summary(lamp);
        }
        if let Some(maze) = self.maze_episode.as_ref() {
            return MazeEpisodeObservation::summary(maze);
        }
        if let Some(state) = self.stall_combat {
            return format!("{} [stall_combat={state:?}]", arm.name());
        }
        if let Some(trips) = self.loot_trips {
            return format!(
                "{} [pre-style trips={} deposited={} steals={}]",
                arm.name(),
                trips.trips,
                trips.deposited,
                trips.steals
            );
        }
        if let Some(s) = self.combat_bank_returns {
            return format!("{} [bank_return={s:?}]", arm.name());
        }
        let random = self
            .random_event
            .as_ref()
            .filter(|_| {
                matches!(
                    self.current_step().kind,
                    StepKind::ObserveRandomEvent { .. }
                )
            })
            .map(RandomEventEpisode::summary);
        random.unwrap_or_else(|| arm.name())
    }
}

/// The per-poll inputs the running-step blocks share.
struct TickContext {
    hold: bool,
    dirty: bool,
    observed_game_tick: u32,
    game_tick_delta: u32,
}

/// The arm-watch results the hold computation and budget need.
struct ArmWatches {
    bank_return_ready: bool,
    waited_game_ticks: u32,
}

/// The native-episode and arm holds the advance verdict needs.
struct Holds {
    native_episode_holds: bool,
    arm_holds: bool,
}
