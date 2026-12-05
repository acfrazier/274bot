//! The fold side of a saved Fight (design V11D 3, 4 and 6): revoking stale
//! offers, applying the escape walk the observation sent, and folding the
//! child's typed outcome into the active Evade run.
use super::*;

use api::random::FightRead;

impl Guardian {
    /// The active Evade state's name ("" when no Evade state is active).
    fn evade_name(&self) -> String {
        self.evade
            .as_ref()
            .map_or("", |state| state.name.as_str())
            .to_owned()
    }

    /// Live changes revoke before anything else dispatches: a change of
    /// policy or toggle keeps the episode's Host ownership.
    pub(super) fn revoke_stale(
        &mut self,
        source: &mut dyn RandomClaimSource,
        run: EvadeRun,
        token: FightToken,
        settings: &ProfileSettings,
        context: &GuardianLiveContext<'_>,
    ) {
        if run.response.token().is_none() {
            return;
        }
        if !settings.random_events {
            source.fight_revoke(token, FightCancel::HandlingOff);
        } else if Self::saved_policy(context, &self.evade_name()) != RandomEventPolicy::Fight {
            source.fight_revoke(token, FightCancel::SettingChanged);
        }
    }

    /// Apply the escape walk the observation sent: only the flee
    /// bookkeeping returns; the response stays.
    pub(super) fn apply_sent_run(&mut self, sent: Option<SentEscape>) {
        let Some(sent) = sent else {
            return;
        };
        if let Some(run) = self.evade_run_in_flight_mut() {
            let response = run.response;
            *run = EvadeRun {
                response,
                ..sent.run
            };
            run.staged = false;
        }
        if sent.fled {
            if let Some(state) = self.evade.as_mut() {
                state.has_fled = true;
            }
        }
    }

    /// Fold the child's typed outcome into the active event.
    pub(super) fn fold_outcome(
        &mut self,
        source: &mut dyn RandomClaimSource,
        read: FightRead,
        token: FightToken,
        snap: &GameSnapshot,
    ) {
        match read.outcome {
            FightOutcome::Pending => self.fold_pending(read, token),
            FightOutcome::Killed => self.fold_killed(source, token),
            FightOutcome::TargetGone => {
                source.fight_release(token);
                self.fight_to_flee(None, read.blocked_until, ResponseReason::FightEnded);
            }
            FightOutcome::FleeRequired(reason) => {
                self.fold_flee_required(source, read, token, snap, reason)
            }
            FightOutcome::Cancelled(_) => {
                source.fight_release(token);
                self.fight_to_flee(None, read.blocked_until, ResponseReason::Cancelled);
                self.fight_start_counter(snap);
            }
            FightOutcome::Died => {
                source.fight_release(token);
                self.fight_spend();
                self.end_solver();
                self.end_any_family();
            }
            FightOutcome::Failed(reason) => self.fold_failed(source, read, token, snap, reason),
        }
    }

    /// The child still runs: record its phase and any admitted input lock.
    fn fold_pending(&mut self, read: FightRead, token: FightToken) {
        let response = match read.phase {
            FightPhase::Offered => Response::CombatPending(token),
            FightPhase::Ending => Response::CombatEnding(token),
            FightPhase::Fighting | FightPhase::Escaping | FightPhase::Done => {
                Response::CombatRunning(token)
            }
        };
        if let Some(run) = self.evade_run_in_flight_mut() {
            run.response = response;
            run.lock_until = read.blocked_until;
        }
    }

    /// The child won: the event ends when the actor's removal is observed.
    fn fold_killed(&mut self, source: &mut dyn RandomClaimSource, token: FightToken) {
        source.fight_release(token);
        self.fight_spend();
        if let Some(run) = self.evade_run_in_flight_mut() {
            run.response = Response::Won;
            run.lock_until = None;
        }
    }

    /// The child needs the walk out: its upkeep guard serves the escape
    /// while it can; the walk is staged through it.
    fn fold_flee_required(
        &mut self,
        source: &mut dyn RandomClaimSource,
        read: FightRead,
        token: FightToken,
        snap: &GameSnapshot,
        reason: FightReason,
    ) {
        let serves = read.phase == FightPhase::Escaping;
        if !serves {
            source.fight_release(token);
        }
        self.fight_to_flee(
            serves.then_some(token),
            read.blocked_until,
            reason_of(reason),
        );
        self.fight_start_counter(snap);
    }

    /// The child failed: the episode budget spends the actor's Fight and
    /// ends the episode; any other reason hands back to the escape solver.
    fn fold_failed(
        &mut self,
        source: &mut dyn RandomClaimSource,
        read: FightRead,
        token: FightToken,
        snap: &GameSnapshot,
        reason: FightReason,
    ) {
        source.fight_release(token);
        if reason == FightReason::EpisodeBudget {
            self.fight_spend();
            if let Some(state) = self.evade.as_mut() {
                state.gave_up = true;
            }
            self.end_solver();
            self.end_any_family();
        } else {
            self.fight_to_flee(None, read.blocked_until, reason_of(reason));
            self.fight_start_counter(snap);
        }
    }
}
