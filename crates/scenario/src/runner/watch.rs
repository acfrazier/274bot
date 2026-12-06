//! Per-step witnesses: loot trips, combat across bank returns, stall combat, lamp redemption, Maze completion, ground guard, random events, and the XP/chat baselines those watches arm.

use api::interact::cheat;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;

use crate::evidence::GroundGuardItem;
use crate::random_episode::{Frame, Verdict};
use crate::{Proof, StepKind};

use super::episode::{
    LampEpisodeObservation, MazeEpisodeObservation, StallCombatObservation, LAMP_AWARD_MARKER,
};
use super::receipt::{inventory_total, on_maze_square, snapshot_tile, tile_distance};
use super::types::Phase;
use super::ScenarioRunner;

impl ScenarioRunner {
    /// Restart the style watch's budget at each completed pre-style trip and
    /// each progress-stat XP gain, and fail when the card fights without its
    /// style while it holds food.
    pub(super) fn observe_loot_trips(&mut self, style: Proof) -> Result<(), String> {
        let StepKind::ObserveStyleAcrossLootTrips {
            deposit_id,
            food,
            progress_stat,
        } = self.current_step().kind
        else {
            return Ok(());
        };
        let progress_xp = self.stat_xp(progress_stat);
        let style_holds = self.holds(style);
        let food_held = self
            .snapshot
            .inv()
            .iter()
            .any(|(id, count)| *count > 0 && food.contains(id));
        let melee_xp = match (self.stat_xp(0), self.stat_xp(2), self.stat_xp(1)) {
            (Some(attack), Some(strength), Some(defence)) => Some([attack, strength, defence]),
            _ => None,
        };
        let fresh_bank = self.snapshot.ingame()
            && self.snapshot.scene_state() == 2
            && self.snapshot.bank_component_id() >= 0
            && self.snapshot.bank_loaded();
        let banked: i32 = if fresh_bank {
            self.snapshot
                .bank()
                .iter()
                .filter(|row| row.def.id == deposit_id)
                .map(|row| row.count)
                .sum()
        } else {
            0
        };
        let Some(state) = self.loot_trips.as_mut() else {
            return Ok(());
        };
        let rose = match (state.melee_xp, melee_xp) {
            (Some(before), Some(now)) => before.iter().zip(now).any(|(old, new)| new > *old),
            _ => false,
        };
        if melee_xp.is_some() {
            state.melee_xp = melee_xp;
        }
        let progressed = matches!(
            (state.progress_xp, progress_xp),
            (Some(before), Some(now)) if now > before
        );
        if progress_xp.is_some() {
            state.progress_xp = progress_xp;
        }
        if rose && food_held && !style_holds {
            return Err(format!(
                "melee XP rose while stall food was held and {} did not hold",
                style.name()
            ));
        }
        if banked > state.deposited {
            state.deposited = banked;
            state.trips += 1;
            self.game_ticks_waited = 0;
        }
        if progressed {
            state.steals += 1;
            self.game_ticks_waited = 0;
        }
        Ok(())
    }

    pub(super) fn observe_combat_bank_returns(&mut self, arm: Proof) -> Result<bool, &'static str> {
        let StepKind::ObserveCombatAcrossBankReturns {
            stand,
            radius,
            max_restarts,
        } = self.current_step().kind
        else {
            return Ok(true);
        };
        let Proof::FreshStatXpGain { id, .. } = arm else {
            return Err("bank-return combat watch requires a fresh XP arm");
        };
        let at_stand = Proof::ArrivedNear {
            x: stand.x,
            z: stand.z,
            level: stand.level,
            radius,
        }
        .check(&self.snapshot, None);
        let fresh_bank = Proof::BankOpen.check(&self.snapshot, None);
        let bank_closed = Proof::BankClosed.check(&self.snapshot, None);
        let bank_generation = self.snapshot.bank_session_generation();
        let xp = self.stat_xp(id);
        let Some(state) = self.combat_bank_returns.as_mut() else {
            return Ok(false);
        };
        if !state.bank_open_seen
            && fresh_bank
            && !at_stand
            && bank_generation > state.bank_generation
        {
            if state.restarts >= max_restarts {
                return Err("bank-return restart limit spent without fresh combat XP");
            }
            state.bank_open_seen = true;
            state.bank_generation = bank_generation;
            self.game_ticks_waited = 0;
        }
        if state.bank_open_seen {
            if bank_closed && at_stand && bank_generation > state.bank_generation {
                state.bank_open_seen = false;
                state.restarts += 1;
                self.fresh_xp_baseline = xp.map(|xp| (id, xp));
                self.game_ticks_waited = 0;
            }
            return Ok(false);
        }
        Ok(bank_closed)
    }

    pub(super) fn observe_stall_combat(&mut self, xp_gained: bool) -> Result<bool, &'static str> {
        let StepKind::ObserveStallCombat { stand, guard_ready } = self.current_step().kind else {
            return Ok(true);
        };
        let bank_open = self.snapshot.bank_component_id() >= 0;
        let state = self
            .stall_combat
            .get_or_insert(StallCombatObservation::FirstSession);
        match state {
            StallCombatObservation::FirstSession => {
                if xp_gained {
                    return Ok(true);
                }
                if bank_open {
                    *state = StallCombatObservation::FirstBank;
                }
            }
            StallCombatObservation::FirstBank => {
                if Proof::BankClosed.check(&self.snapshot, None) {
                    *state = StallCombatObservation::Returning;
                }
            }
            StallCombatObservation::Returning => {
                if (Proof::ArrivedNear {
                    x: stand.x,
                    z: stand.z,
                    level: stand.level,
                    radius: 6,
                })
                .check(&self.snapshot, None)
                {
                    let ready = guard_ready.check(&self.snapshot, self.obj_names.as_deref());
                    *state = StallCombatObservation::SecondSession { guard_ready: ready };
                    return Ok(ready);
                }
            }
            StallCombatObservation::SecondSession { guard_ready: seen } => {
                if let Some(result) = observe_stall_second_session(
                    seen,
                    guard_ready,
                    &self.snapshot,
                    self.obj_names.as_deref(),
                    xp_gained,
                ) {
                    return result;
                }
            }
        }
        Ok(false)
    }

    /// Update the current lamp episode from the native host hold input and
    /// this frame's snapshot. Returns `None` for ordinary steps and completion
    /// for the dedicated observation step.
    pub(super) fn observe_lamp_redemption(&mut self, hold: bool) -> Option<bool> {
        let (lamp_id, reward_stat) = match self.current_step().kind {
            StepKind::ObserveLampRedemption {
                lamp_id,
                reward_stat,
            } => (lamp_id, reward_stat),
            _ => return None,
        };
        let lamp_here = self
            .snapshot
            .inv()
            .iter()
            .any(|(id, count)| *id == lamp_id && *count > 0);
        let reward_xp = self.stat_xp(reward_stat);
        let active_continue =
            Proof::ActiveContinue.check(&self.snapshot, self.obj_names.as_deref());
        let authentic_award = active_continue
            && self
                .snapshot
                .chat_modal_texts()
                .iter()
                .any(|line| line.contains(LAMP_AWARD_MARKER));
        let state = self
            .lamp_episode
            .get_or_insert_with(LampEpisodeObservation::default);

        if state.reward_baseline.is_none() {
            state.reward_baseline = reward_xp;
        }
        state.lamp_seen |= lamp_here;
        state.hold_seen |= lamp_here && hold;
        if !active_continue && !state.dialogue_seen {
            state.clear_before_dialogue = true;
        }

        let reward_now = state
            .reward_baseline
            .zip(reward_xp)
            .is_some_and(|(before, now)| now > before);
        let consumed_now = state.lamp_seen && !lamp_here;
        state.reward_seen |= reward_now;
        state.consumed_seen |= consumed_now;

        // xplamp_confirm emits multiple packets before mesbox, so the client
        // may publish the durable reward and award continuation on different
        // frames. Bind the continuation to the selected-289 award text and
        // this post-injection held episode instead of requiring an atomic
        // reward/consumption edge. A stale entry dialogue still cannot count.
        if authentic_award && state.clear_before_dialogue && state.lamp_seen && state.hold_seen {
            state.dialogue_seen = true;
        }
        if state.dialogue_seen && !active_continue {
            state.dialogue_drained = true;
        }
        if state.hold_seen
            && state.reward_seen
            && state.consumed_seen
            && state.dialogue_drained
            && !hold
        {
            state.released = true;
        }
        Some(state.released)
    }

    pub(super) fn observe_maze_completion(&mut self, hold: bool) -> Option<bool> {
        let (spawns, shrine, shrine_radius, min_progress, entry_shot) =
            match self.current_step().kind {
                StepKind::ObserveMazeCompletion {
                    spawns,
                    shrine,
                    shrine_radius,
                    min_progress,
                    entry_shot,
                    ..
                } => (spawns, shrine, shrine_radius, min_progress, entry_shot),
                _ => return None,
            };
        let Some(state) = self.maze_episode.as_mut() else {
            // A disconnect/session boundary clears the episode. Never
            // recapture a post-event tile as a new return baseline.
            return Some(false);
        };
        let tile = snapshot_tile(&self.snapshot);
        let inv_total = inventory_total(&self.snapshot);
        let entry_capture =
            maze_entry_capture(state, tile, &self.snapshot, inv_total, spawns, hold);
        maze_progress(
            state,
            tile,
            hold,
            spawns,
            MazeProgressTerms {
                min_progress,
                shrine,
                shrine_radius,
            },
        );
        maze_settle(state, &self.snapshot, tile, spawns, inv_total, hold);
        let released = state.released;
        let return_tile = state.return_tile;

        if let Some(entry) = entry_capture {
            println!(
                "MAZE_START: spawn=({},{},{}) return={:?}",
                entry.x, entry.z, entry.level, return_tile
            );
            if let Some(sink) = self.shot_sink.as_mut() {
                sink(entry_shot, &self.snapshot);
            }
        }
        Some(released)
    }

    pub(super) fn stat_xp(&self, id: i32) -> Option<i32> {
        self.snapshot
            .stats()
            .iter()
            .find(|stat| stat.index == id)
            .map(|stat| stat.xp)
    }

    pub(super) fn capture_xp_baseline(&mut self, proof: Proof) {
        let id = match proof {
            Proof::StatXpGain { id, .. } => {
                if self.xp_baselines.iter().any(|(i, _)| *i == id) {
                    return;
                }
                id
            }
            Proof::FreshStatXpGain { id, .. } => {
                if !self.snapshot.ingame() || self.fresh_xp_baseline.is_some() {
                    return;
                }
                id
            }
            _ => return,
        };
        let Some(xp) = self
            .snapshot
            .stats()
            .iter()
            .find(|s| s.index == id)
            .map(|s| s.xp)
        else {
            return;
        };
        if matches!(proof, Proof::FreshStatXpGain { .. }) {
            self.fresh_xp_baseline = Some((id, xp));
        } else {
            self.xp_baselines.push((id, xp));
        }
    }

    pub(super) fn retry_xp_baselines(&mut self) {
        match self.phase {
            Phase::Running => self.capture_xp_baseline(self.current_step().wait.arm),
            Phase::Proving => self.capture_xp_baseline(self.scenario.proof),
            _ => {}
        }
    }

    /// Latch the step-start chat baseline for FreshTutorial, FreshChat,
    /// FreshQuestCompletion, and (when no previous-step baseline was handed
    /// over) FreshChatSincePreviousStep. A stale line at or below this
    /// sequence cannot satisfy the wait.
    pub(super) fn capture_chat_baseline(&mut self, proof: Proof) {
        if !matches!(
            proof,
            Proof::FreshTutorial
                | Proof::FreshChat { .. }
                | Proof::FreshChatSincePreviousStep { .. }
                | Proof::FreshQuestCompletion { .. }
        ) {
            return;
        }
        if self.fresh_chat_baseline.is_some() {
            return;
        }
        self.fresh_chat_baseline = Some(crate::tutorial::chat_baseline(&self.snapshot));
    }

    /// Latch the baseline the next step will use when its arm is
    /// [`Proof::FreshChatSincePreviousStep`]: the newest chat sequence at
    /// the moment the current (previous) step begins. A burst sent while
    /// this step runs stays above the baseline; history from before this
    /// step does not.
    pub(super) fn capture_next_chat_baseline(&mut self) {
        if self.next_fresh_chat_baseline.is_some() {
            return;
        }
        let Some(next) = self.scenario.steps.get(self.step + 1) else {
            return;
        };
        if matches!(next.wait.arm, Proof::FreshChatSincePreviousStep { .. }) {
            self.next_fresh_chat_baseline = Some(crate::tutorial::chat_baseline(&self.snapshot));
        }
    }

    /// Latch [`Proof::VisitedWithin`] when a dirty snapshot first shows the
    /// player inside the current step's proof rectangle. The snapshot reader
    /// checks this before it evaluates the step's arm.
    pub(super) fn observe_visited(&mut self) {
        if self.visited_within {
            return;
        }
        let Proof::VisitedWithin {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } = self.current_step().wait.arm
        else {
            return;
        };
        if crate::proof::visited_within_contains(&self.snapshot, min_x, max_x, min_z, max_z, level)
        {
            self.visited_within = true;
        }
    }

    pub(super) fn retry_chat_baseline(&mut self) {
        if !matches!(self.phase, Phase::Running) {
            return;
        }
        if !self.snapshot.ingame() {
            return;
        }
        self.capture_chat_baseline(self.current_step().wait.arm);
        self.capture_next_chat_baseline();
    }

    pub(super) fn observe_ground_guard(&mut self, arm: Proof) {
        if !matches!(arm, Proof::GroundItemIdsAbsentNear { .. }) {
            return;
        }
        let Some(guard) = self.ground_guard.as_mut() else {
            return;
        };
        guard.ticks_waited = self.snapshot.tick().wrapping_sub(guard.start_tick);
        for item in self
            .snapshot
            .ground_items()
            .iter()
            .filter(|item| arm.ground_guard_contains(item))
        {
            let tile = [item.tile.x, item.tile.z, item.tile.level];
            if let Some(seen) = guard
                .items_seen
                .iter_mut()
                .find(|seen| seen.id == item.def.id && seen.tile == tile)
            {
                seen.count = seen.count.max(item.count);
            } else {
                guard.items_seen.push(GroundGuardItem {
                    id: item.def.id,
                    count: item.count,
                    tile,
                });
            }
        }
    }

    /// Feed the current frame to the armed random-event episode and send
    /// its trigger when it asks for one. Steps without an episode pass.
    pub(super) fn observe_random_event(&mut self, client: &mut Client, hold: bool) -> Verdict {
        if !matches!(
            self.current_step().kind,
            StepKind::ObserveRandomEvent { .. }
        ) {
            return Verdict::Pass;
        }
        let Some(episode) = self.random_event.as_mut() else {
            return Verdict::Pass;
        };
        let frame = Frame::from_snapshot(
            &self.snapshot,
            episode.cell(),
            hold,
            self.obj_names.as_deref(),
            self.guardian_fight_outcome,
            self.guardian_no_progress_ticks,
        );
        let command = episode.next_send(&frame);
        if let Some(command) = command {
            self.log_step("random-event-trigger", Some(&command));
            if !cheat(client, &command).is_sent() {
                return Verdict::Fail(format!("driver rejected `{command}`"));
            }
        }
        self.random_event
            .as_mut()
            .expect("armed episode")
            .observe(frame)
    }
}

/// The second stall session: re-check Guard readiness, then decide on fresh
/// XP or the bank. `None` keeps the run waiting.
fn observe_stall_second_session(
    seen: &mut bool,
    guard_ready: Proof,
    snap: &api::snapshot::GameSnapshot,
    names: Option<&api::obj_names::ObjNames>,
    xp_gained: bool,
) -> Option<Result<bool, &'static str>> {
    if !*seen {
        *seen = guard_ready.check(snap, names);
    }
    if *seen && xp_gained {
        return Some(Ok(true));
    }
    if snap.bank_component_id() >= 0 {
        return Some(Err(
            "second stall session reached the bank without renewed Guard readiness and combat XP",
        ));
    }
    None
}

/// Latch the pre-entry return baseline and the maze entry tile; returns the
/// entry tile captured this poll, if any.
fn maze_entry_capture(
    state: &mut MazeEpisodeObservation,
    tile: Option<WorldTile>,
    snap: &GameSnapshot,
    inv_total: i32,
    spawns: &'static [WorldTile],
    hold: bool,
) -> Option<WorldTile> {
    let ready = snap.ingame() && snap.scene_state() == 2;
    let mut entry_capture = None;
    if state.entry.is_none() && ready {
        if let Some(outside) = tile.filter(|tile| !on_maze_square(*tile, spawns)) {
            state.return_tile = Some(outside);
            state.reward_baseline = Some(inv_total);
        }
    }
    if state.entry.is_none() && hold {
        if let Some(tile) = tile.filter(|tile| spawns.contains(tile)) {
            state.entry = Some(tile);
            state.last_maze_tile = Some(tile);
            entry_capture = Some(tile);
        }
    }
    entry_capture
}

/// Track maze tile changes, max progress and the shrine sighting while the
/// guardian hold keeps the traveller on a maze square.
fn maze_progress(
    state: &mut MazeEpisodeObservation,
    tile: Option<WorldTile>,
    hold: bool,
    spawns: &'static [WorldTile],
    terms: MazeProgressTerms,
) {
    if let (Some(entry), Some(here)) = (state.entry, tile) {
        if hold && on_maze_square(here, spawns) {
            let progressed_before = state.progress_seen;
            if state.last_maze_tile != Some(here) {
                state.tile_changes += 1;
                state.last_maze_tile = Some(here);
            }
            state.max_progress = state.max_progress.max(tile_distance(entry, here));
            if state.tile_changes >= 2 && state.max_progress >= terms.min_progress {
                state.progress_seen = true;
            }
            if progressed_before && tile_distance(here, terms.shrine) <= terms.shrine_radius {
                state.shrine_seen = true;
            }
        }
    }
}

/// Mark the episode returned, reward-seen and released as the watch closes.
fn maze_settle(
    state: &mut MazeEpisodeObservation,
    snap: &GameSnapshot,
    tile: Option<WorldTile>,
    spawns: &'static [WorldTile],
    inv_total: i32,
    hold: bool,
) {
    let ready = snap.ingame() && snap.scene_state() == 2;
    if state.shrine_seen
        && ready
        && tile == state.return_tile
        && tile.is_some_and(|tile| !on_maze_square(tile, spawns))
    {
        state.returned = true;
    }
    if state.returned {
        state.reward_seen |= state
            .reward_baseline
            .is_some_and(|baseline| inv_total > baseline);
    }
    if state.returned && state.reward_seen && ready && !hold {
        state.released = true;
    }
}

/// Step configuration for the maze progress watch.
struct MazeProgressTerms {
    min_progress: i32,
    shrine: WorldTile,
    shrine_radius: i32,
}
