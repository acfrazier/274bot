//! The duel-teardown state machine and its receipt.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct DuelTeardownReceipt {
    pub(super) actor: String,
    pub(super) peer: String,
    pub(super) outcome: DuelOutcome,
    pub(super) loc: Option<api::snapshot::WorldTile>,
    pub(super) prompt: Option<&'static str>,
    pub(super) primary_return: api::snapshot::WorldTile,
    pub(super) primary_tick: Option<u32>,
    pub(super) peer_return: api::snapshot::WorldTile,
    pub(super) peer_tick: Option<u32>,
    pub(super) forfeit_action_sent: bool,
    pub(super) confirmation_sent: bool,
    pub(super) primary_disconnected: bool,
    pub(super) peer_disconnected: bool,
}

impl DuelTeardownReceipt {
    pub(super) fn emit(&self) {
        let tile = |tile: api::snapshot::WorldTile| serde_json::json!({"x": tile.x, "z": tile.z, "level": tile.level});
        let receipt = serde_json::json!({
            "actor": self.actor,
            "peer": self.peer,
            "branch": self.outcome.label(),
            "loc_id": self.loc.map(|_| DUEL_TRAPDOOR_ID),
            "loc": self.loc.map(tile),
            "prompt": self.prompt,
            "primary_return": tile(self.primary_return),
            "primary_return_tick": self.primary_tick,
            "peer_return": tile(self.peer_return),
            "peer_return_tick": self.peer_tick,
            "primary_disconnected": self.primary_disconnected,
            "peer_disconnected": self.peer_disconnected,
            "forfeit_action_sent": self.forfeit_action_sent,
            "confirmation_sent": self.confirmation_sent,
        });
        eprintln!("LIVE_DUEL_TEARDOWN: {receipt}");
    }
}

/// Engine order is Forfeit interaction → exact Yes/No prompt → duel finish
/// → reset telejump; wait for both lobby tiles before Logout
/// (`content/scripts/minigames/game_duelarena/scripts/duel_forfeit.rs2:1-16`,
/// `content/scripts/minigames/game_duelarena/scripts/duel_arena_finish.rs2:27-49,62-78`).
pub(super) struct LiveDuelLogout {
    pub(super) actor: String,
    pub(super) peer: String,
    pub(super) pen: DuelArea,
    pub(super) nav_world: Arc<nav_planner::world::NavWorld>,
    pub(super) snapshot: api::snapshot::GameSnapshot,
    pub(super) pair: DuelPairObservation,
    pub(super) phase: DuelLogoutPhase,
    pub(super) pending: Option<DuelAction>,
    pub(super) target: Option<DuelLoc>,
    pub(super) approach: Option<api::snapshot::WorldTile>,
    pub(super) forfeit_outcome: bool,
    pub(super) natural_outcome: bool,
    pub(super) prompt_seen: bool,
    pub(super) forfeit_action_sent: bool,
    pub(super) confirmation_sent: bool,
    pub(super) failure: Option<String>,
    pub(super) selection_trace_recorded: bool,
    pub(super) approach_trace_recorded: bool,
}

impl LiveDuelLogout {
    pub(super) fn new(
        actor: String,
        peer: String,
        pen: DuelArea,
        nav_world: Arc<nav_planner::world::NavWorld>,
        pair: DuelPairObservation,
    ) -> Self {
        let phase = if pair.common_pen() == Some(pen) {
            DuelLogoutPhase::NeedApproach
        } else {
            DuelLogoutPhase::AwaitStablePair
        };
        Self {
            actor,
            peer,
            pen,
            nav_world,
            snapshot: api::snapshot::GameSnapshot::new(),
            pair,
            phase,
            pending: None,
            target: None,
            approach: None,
            forfeit_outcome: pair.primary.forfeit_outcome || pair.peer.forfeit_outcome,
            natural_outcome: pair.primary.natural_outcome || pair.peer.natural_outcome,
            prompt_seen: false,
            forfeit_action_sent: false,
            confirmation_sent: false,
            failure: None,
            selection_trace_recorded: false,
            approach_trace_recorded: false,
        }
    }

    pub(super) fn observe_pair(&mut self, pair: DuelPairObservation) {
        self.pair = pair;
        self.forfeit_outcome |= pair.primary.forfeit_outcome || pair.peer.forfeit_outcome;
        self.natural_outcome |= pair.primary.natural_outcome || pair.peer.natural_outcome;
        if self.forfeit_outcome && self.natural_outcome {
            self.failure = Some("duel result evidence conflicts".into());
        }

        if !pair.both_connected() && pair.any_connected_in_pen() {
            self.failure = Some("one duel account disconnected before both lobby returns".into());
        }
        if !pair.connected_slots_known() {
            self.pending = None;
        }
        if pair.both_in_lobby() {
            if !self.outcome_seen() {
                if self.confirmation_sent {
                    self.forfeit_outcome = true;
                } else {
                    self.natural_outcome = true;
                }
            }
            self.pending = None;
        }
        if self.outcome_seen() && !self.confirmation_sent {
            self.pending = None;
        }
        if self.phase == DuelLogoutPhase::AwaitStablePair {
            if let Some(pen) = pair.common_pen() {
                self.pen = pen;
                if !self.outcome_seen() {
                    self.phase = DuelLogoutPhase::NeedApproach;
                }
            }
        }
    }

    fn outcome_seen(&self) -> bool {
        self.forfeit_outcome || self.natural_outcome
    }

    pub(super) fn outcome(&self) -> Option<DuelOutcome> {
        if self.forfeit_outcome {
            Some(DuelOutcome::Forfeit)
        } else if self.natural_outcome {
            Some(DuelOutcome::NaturalFinish)
        } else {
            None
        }
    }

    fn plan_next(
        &mut self,
        pair: DuelPairObservation,
        actor_snapshot: &api::snapshot::GameSnapshot,
    ) {
        self.observe_pair(pair);
        if self.failure.is_some()
            || self.pending.is_some()
            || self.confirmation_sent
            || self.phase == DuelLogoutPhase::AwaitReturns
            || self.outcome_seen()
        {
            return;
        }
        if !pair.both_connected()
            || !pair.primary.loaded
            || !pair.peer.loaded
            || pair.common_pen() != Some(self.pen)
            || !actor_snapshot.ingame()
            || actor_snapshot.scene_state() != 2
            || !actor_snapshot.scene().available
        {
            return;
        }
        let Some((x, z, level)) = actor_snapshot.tile() else {
            return;
        };
        let actor_tile = api::snapshot::WorldTile { x, z, level };
        if pair.primary.tile != Some(actor_tile) || !self.pen.contains(actor_tile) {
            return;
        }

        match self.phase {
            DuelLogoutPhase::AwaitStablePair => {}
            DuelLogoutPhase::NeedApproach => {
                let (target, approach) = match select_duel_trapdoor(
                    actor_snapshot,
                    &self.nav_world,
                    self.pen,
                    actor_tile,
                ) {
                    Ok(selected) => selected,
                    Err(error) => {
                        self.failure = Some(error);
                        return;
                    }
                };
                self.target = Some(target);
                self.approach = Some(approach);
                match duel_loc_operable_from(actor_snapshot, target, actor_tile, approach) {
                    Some(true) => self.pending = Some(DuelAction::Forfeit(target)),
                    Some(false) => self.pending = Some(DuelAction::Walk(approach)),
                    None => self.failure = Some("duel trapdoor reachability is unknown".into()),
                }
            }
            DuelLogoutPhase::Approaching => {
                let Some(target) = self.target else {
                    self.failure = Some("duel trapdoor target was not retained".into());
                    return;
                };
                let Some(approach) = self.approach else {
                    self.failure = Some("duel trapdoor approach was not retained".into());
                    return;
                };
                if actor_tile == approach {
                    self.pending = Some(DuelAction::Forfeit(target));
                }
            }
            DuelLogoutPhase::AwaitPrompt => self.plan_confirmation(actor_snapshot),
            DuelLogoutPhase::AwaitReturns => {}
        }
    }

    fn plan_confirmation(&mut self, snapshot: &api::snapshot::GameSnapshot) {
        if duel_modal_contains(snapshot, DUEL_NO_FORFEIT_MESSAGE) {
            self.failure = Some("engine refused forfeit: no_forfeit rule".into());
            return;
        }
        let prompt_present = snapshot
            .chat_modal_texts()
            .iter()
            .any(|text| text.trim().eq_ignore_ascii_case(DUEL_FORFEIT_PROMPT));
        let has_chat_evidence = snapshot.modals().chat != -1
            || !snapshot.chat_modal_texts().is_empty()
            || !snapshot.chat_options().is_empty();
        if prompt_present {
            if snapshot.modals().chat == -1 || snapshot.chat_options().is_empty() {
                return;
            }
            let options = snapshot.chat_options();
            if options.len() != 2
                || !options[0].text.trim().eq_ignore_ascii_case("Yes")
                || !options[1].text.trim().eq_ignore_ascii_case("No")
            {
                self.failure =
                    Some("forfeit prompt choices are not the expected Yes/No pair".into());
                return;
            }
            self.prompt_seen = true;
            self.pending = Some(DuelAction::ConfirmYes);
        } else if has_chat_evidence || !snapshot.main_modal_texts().is_empty() {
            self.failure = Some("unexpected or stale modal while awaiting forfeit prompt".into());
        }
    }

    pub(super) fn dispatch_frame(&mut self, client: &mut Client, session_boundary: bool) {
        if session_boundary {
            self.snapshot.reset_session(client.gens);
        }
        self.snapshot.rebuild(client);
        if self.pending.is_none() {
            let pair = self.pair;
            let snapshot =
                std::mem::replace(&mut self.snapshot, api::snapshot::GameSnapshot::new());
            self.plan_next(pair, &snapshot);
            self.snapshot = snapshot;
        }
        self.capture_frame_trace(client);
        let Some(action) = self.pending.take() else {
            return;
        };
        if self.failure.is_some()
            || !self.pair.both_connected()
            || !self.pair.connected_slots_known()
            || self.pair.common_pen() != Some(self.pen)
        {
            return;
        }
        let Some((x, z, level)) = self.snapshot.tile() else {
            return;
        };
        let actor_tile = api::snapshot::WorldTile { x, z, level };
        if self.pair.primary.tile != Some(actor_tile) || !self.pen.contains(actor_tile) {
            return;
        }

        let send = match action {
            DuelAction::Walk(tile) => {
                if self.phase != DuelLogoutPhase::NeedApproach || !self.pen.contains(tile) {
                    self.failure = Some("stale duel approach action".into());
                    return;
                }
                if actor_tile == tile {
                    self.accepted(action);
                    return;
                }
                let mut interactions = api::interact::Interactions::new(&self.snapshot, client);
                interactions.walk(tile)
            }
            DuelAction::Forfeit(target) => {
                if !matches!(
                    self.phase,
                    DuelLogoutPhase::NeedApproach | DuelLogoutPhase::Approaching
                ) {
                    self.failure = Some("stale duel forfeit action".into());
                    return;
                }
                let Some(approach) = self.approach else {
                    self.failure = Some("duel trapdoor approach was not retained".into());
                    return;
                };
                match dispatch_duel_forfeit(&self.snapshot, target, actor_tile, approach, client) {
                    Ok(Some(send)) => send,
                    Ok(None) => return,
                    Err(error) => {
                        self.failure = Some(error.into());
                        return;
                    }
                }
            }
            DuelAction::ConfirmYes => {
                if self.phase != DuelLogoutPhase::AwaitPrompt
                    || !self.prompt_seen
                    || !snapshot_has_forfeit_prompt(&self.snapshot)
                {
                    return;
                }
                let mut interactions = api::interact::Interactions::new(&self.snapshot, client);
                interactions.answer_choice(1)
            }
        };

        match send {
            api::interact::SendResult::Sent { tick, .. } => {
                self.accepted(action);
                eprintln!(
                    "[tui-play] duel teardown action={} actor={} tick={tick}",
                    duel_action_label(action),
                    self.actor
                );
            }
            api::interact::SendResult::Refused { tick, reason } => {
                self.failure = Some(format!(
                    "{} action refused at tick {tick}: {reason:?}",
                    self.phase.label()
                ));
            }
        }
    }

    fn capture_frame_trace(&mut self, client: &client::client::Client) {
        let Some((x, z, level)) = self.snapshot.tile() else {
            return;
        };
        let actor_tile = api::snapshot::WorldTile { x, z, level };
        if !self.pair.both_connected()
            || !self.pair.primary.loaded
            || !self.pair.peer.loaded
            || self.pair.common_pen() != Some(self.pen)
            || !self.snapshot.ingame()
            || self.snapshot.scene_state() != 2
            || !self.snapshot.scene().available
            || self.pair.primary.tile != Some(actor_tile)
            || !self.pen.contains(actor_tile)
        {
            return;
        }

        if !self.selection_trace_recorded
            && self.phase == DuelLogoutPhase::NeedApproach
            && self.target.is_some()
        {
            self.selection_trace_recorded = true;
            let trace = duel_frame_trace(
                "selection",
                &self.snapshot,
                client,
                self.pen,
                actor_tile,
                self.target,
                self.approach,
            );
            eprintln!("LIVE_DUEL_FRAME_TRACE: {trace}");
        }
        if !self.approach_trace_recorded
            && self.phase == DuelLogoutPhase::Approaching
            && self.target.is_some()
            && self.approach == Some(actor_tile)
        {
            self.approach_trace_recorded = true;
            let trace = duel_frame_trace(
                "first_ready_approach",
                &self.snapshot,
                client,
                self.pen,
                actor_tile,
                self.target,
                self.approach,
            );
            eprintln!("LIVE_DUEL_FRAME_TRACE: {trace}");
        }
    }

    pub(super) fn accepted(&mut self, action: DuelAction) {
        match action {
            DuelAction::Walk(_) => self.phase = DuelLogoutPhase::Approaching,
            DuelAction::Forfeit(target) => {
                self.target = Some(target);
                self.forfeit_action_sent = true;
                self.phase = DuelLogoutPhase::AwaitPrompt;
            }
            DuelAction::ConfirmYes => {
                self.confirmation_sent = true;
                self.phase = DuelLogoutPhase::AwaitReturns;
            }
        }
    }

    pub(super) fn receipt(&self, pair: DuelPairObservation) -> Option<DuelTeardownReceipt> {
        if !pair.both_in_lobby() {
            return None;
        }
        let outcome = self.outcome()?;
        Some(DuelTeardownReceipt {
            actor: self.actor.clone(),
            peer: self.peer.clone(),
            outcome,
            loc: self.target.map(|target| target.tile),
            prompt: self.prompt_seen.then_some(DUEL_FORFEIT_PROMPT),
            primary_return: pair.primary.tile?,
            primary_tick: pair.primary.tick,
            peer_return: pair.peer.tile?,
            peer_tick: pair.peer.tick,
            forfeit_action_sent: self.forfeit_action_sent,
            confirmation_sent: self.confirmation_sent,
            primary_disconnected: false,
            peer_disconnected: false,
        })
    }

    pub(super) fn diagnostic(&self) -> String {
        format!("stage={} {}", self.phase.label(), self.pair.diagnostic())
    }
}
