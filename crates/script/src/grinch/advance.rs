//! The Grinch phase machine: one step of the Take, bank and return phases.

use super::*;
use crate::acquire::{AcquireOutcome, OpenGate};
use crate::ground_take::FailureStatus;
use crate::ground_take::{GroundRefusal, TakeOutcome};
use crate::native::{ScriptFlow, WalkRecoveryFailure, WalkRecoveryFrame, WalkRequest};
use std::task::Poll;

impl Grinch {
    pub(super) fn advance(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
    ) -> Result<(), ScriptFailure> {
        match std::mem::replace(&mut self.phase, Phase::Scan) {
            Phase::AwaitReady | Phase::Scan => self.scan(tick, watch),
            Phase::Idle(previous, expiry) => self.advance_idle(tick, watch, previous, expiry),
            Phase::Take { key, handle } => self.advance_take(tick, key, handle),
            Phase::Bank(bank) => self.advance_bank(tick, watch, bank),
            Phase::Return(handle) => self.advance_return(tick, watch, handle),
            Phase::Stopped => {
                self.phase = Phase::Stopped;
                Ok(())
            }
        }
    }

    /// An idle wait holds until the watch changes or its expiry passes; then the
    /// items are checked again.
    pub(super) fn advance_idle(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
        previous: Watch,
        expiry: Option<u64>,
    ) -> Result<(), ScriptFailure> {
        if previous == watch && expiry.is_none_or(|at| at > tick.cx.evidence().tick) {
            self.phase = Phase::Idle(previous, expiry);
            return Ok(());
        }
        self.set_status(
            NativePhase::Working,
            &format!("checking items, r={}", self.prepared.radius),
        );
        self.scan(tick, watch)
    }

    /// One poll of an in-flight Take; its outcome picks the next phase.
    pub(super) fn advance_take(
        &mut self,
        tick: &mut NativeTick<'_>,
        key: GroundKey,
        mut handle: Box<PrereqGroundTake>,
    ) -> Result<(), ScriptFailure> {
        let result = handle.poll(tick.actions, &mut tick.cx, tick.state);
        if let Poll::Ready(result) = &result {
            self.trace_take(tick, key, result);
        }
        match result {
            Poll::Pending => self.phase = Phase::Take { key, handle },
            Poll::Ready(outcome) => self.take_outcome(tick, key, outcome)?,
        }
        if matches!(self.phase, Phase::Scan) {
            self.clear_target();
            self.set_status(
                NativePhase::Working,
                &format!("checking items, r={}", self.prepared.radius),
            );
        }
        Ok(())
    }

    /// The settled outcome of a Take: a pick, a failed or raced key, or a
    /// refusal that opens a bank trip, excludes the item or invalidates the scan.
    pub(super) fn take_outcome(
        &mut self,
        tick: &mut NativeTick<'_>,
        key: GroundKey,
        outcome: Result<TakeOutcome, ActionError>,
    ) -> Result<(), ScriptFailure> {
        match outcome {
            Ok(TakeOutcome::Picked { units }) => {
                self.picked = self
                    .picked
                    .saturating_add(u64::try_from(units).unwrap_or(0));
                self.failures.record_success(key);
                self.dirty = true;
                tick.note_progress();
            }
            Ok(TakeOutcome::FailedKey) => {
                if matches!(
                    self.failures.record_failure(key, tick.cx.evidence().tick),
                    FailureStatus::Excluded { .. }
                ) {
                    self.append_exclusion(&format!(
                        "excluded {} at {},{},{}: three failed Takes, until next Start",
                        item_label(key.id),
                        key.tile.x,
                        key.tile.z,
                        key.tile.level
                    ));
                }
            }
            Ok(TakeOutcome::LostRace | TakeOutcome::Cancelled) => {}
            Err(ActionError::GroundTake(GroundRefusal::Capacity)) => self.start_bank(tick)?,
            Err(ActionError::GroundTake(GroundRefusal::AlreadyOwned { id })) => {
                self.exclude_id(id, tick);
            }
            Err(ActionError::Stale | ActionError::Cancelled | ActionError::Held) => {
                self.invalidate();
            }
            Err(error) => return Err(self.action_failure(error)),
        }
        Ok(())
    }

    /// One poll of an open bank trip: its receipt checks the deposit, then the
    /// Start tile is the next stop.
    pub(super) fn advance_bank(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
        mut bank: Box<acquire::run::AcquireRun>,
    ) -> Result<(), ScriptFailure> {
        match bank.poll(tick, OpenGate::Open) {
            Poll::Pending => self.phase = Phase::Bank(bank),
            Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => {
                if !receipt.complete
                    || receipt.bank_open
                    || receipt.withdrew_any
                    || receipt.bought != 0
                    || receipt.kept_unbankable
                    || self.selected_held(tick.cx.snapshot()) != 0
                {
                    return Err(self.fail(
                        "bank-incomplete",
                        "selected-only bank transfer or closure was incomplete",
                    ));
                }
                if watch.free_slots <= 0 {
                    return Err(self.fail(
                        "inventory-blocked",
                        "bank trip did not free an inventory slot",
                    ));
                }
                self.banked = self.banked.saturating_add(u64::from(receipt.deposited));
                self.dirty = true;
                self.bank_required = false;
                self.phase = Phase::Return(None);
                self.set_status(NativePhase::Working, "returning to start");
            }
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                return Err(self.fail(
                    "bank-incomplete",
                    "deposit-only bank trip requested acquisition work",
                ))
            }
            Poll::Ready(Err(ActionError::Stale | ActionError::Cancelled | ActionError::Held)) => {
                self.invalidate();
            }
            Poll::Ready(Err(error)) => return Err(self.action_failure(error)),
        }
        Ok(())
    }

    /// The return to the Start tile: an in-flight walk is polled, otherwise the
    /// next recovery attempt is begun while this tick may still continue.
    pub(super) fn advance_return(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
        handle: Option<PrereqWalk>,
    ) -> Result<(), ScriptFailure> {
        let anchor = self.anchor.expect("return follows anchor capture");
        assert!(
            self.return_recovery.is_some(),
            "return episode was prepared"
        );
        match handle {
            Some(walk) => self.poll_return_walk(tick, watch, anchor, walk),
            None if tick.cx.may_continue_this_tick() => self.begin_return_walk(tick, anchor),
            None => {
                self.phase = Phase::Return(None);
                Ok(())
            }
        }
    }

    /// The recovery episode of a return; the phase requires it to exist.
    pub(super) fn return_episode(&mut self) -> &mut WalkRecovery {
        self.return_recovery
            .as_mut()
            .expect("return episode was prepared")
    }

    /// One poll of an in-flight return walk: a receipt is observed by the
    /// recovery episode, and a lost race or a stale view invalidates the scan.
    pub(super) fn poll_return_walk(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
        anchor: WorldTile,
        mut walk: PrereqWalk,
    ) -> Result<(), ScriptFailure> {
        match walk.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.phase = Phase::Return(Some(walk)),
            Poll::Ready(Ok(receipt)) => {
                match self.return_episode().observe(
                    receipt,
                    WalkRecoveryFrame::new(&tick.cx),
                    false,
                ) {
                    None => self.phase = Phase::Return(None),
                    Some(Err(error)) => return Err(self.return_failure(error)),
                    Some(Ok(_)) => {
                        if watch.here != anchor {
                            return Err(self.fail(
                                "return-incomplete",
                                "arrival receipt did not place the player at the Start tile",
                            ));
                        }
                        self.return_recovery = None;
                    }
                }
            }
            Poll::Ready(Err(ActionError::Held | ActionError::Stale | ActionError::Cancelled)) => {
                self.return_episode().suspend_follow();
                self.invalidate();
            }
            Poll::Ready(Err(error)) => return Err(self.action_failure(error)),
        }
        Ok(())
    }

    /// Begin the next return attempt once the episode yields one; a walk the
    /// budget refuses leaves the return for the next tick.
    pub(super) fn begin_return_walk(
        &mut self,
        tick: &mut NativeTick<'_>,
        anchor: WorldTile,
    ) -> Result<(), ScriptFailure> {
        let attempt = match self.return_episode().next(WalkRecoveryFrame::new(&tick.cx)) {
            Poll::Ready(Ok(attempt)) => attempt,
            Poll::Ready(Err(error)) => return Err(self.return_failure(error)),
            Poll::Pending => {
                self.phase = Phase::Return(None);
                return Ok(());
            }
        };
        let request = WalkRequest {
            dialogue_prefer: None,
            target: anchor,
            candidate_goals: None,
            loc_id: None,
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            options: WalkOptions::default(),
            required_after: tick.cx.evidence(),
            evidence: None,
            cross: Box::default(),
            avoid: Box::new([]),
            protect: false,
            food_guard: false,
            cure_guard: false,
            allow: Default::default(),
        };
        match PrereqWalk::begin(request, tick.actions, &mut tick.cx) {
            Ok(walk) => {
                self.return_episode()
                    .submitted(attempt, WalkRecoveryFrame::new(&tick.cx), None);
                self.phase = Phase::Return(Some(walk));
            }
            Err(ActionError::BudgetExhausted) => self.phase = Phase::Return(None),
            Err(error) => return Err(self.action_failure(error)),
        }
        Ok(())
    }

    pub(super) fn return_failure(&mut self, error: WalkRecoveryFailure) -> ScriptFailure {
        if error.is_death() {
            return self.fail(
                "death",
                "Grinch stops on death; Start again to capture a new anchor",
            );
        }
        self.action_failure(error.into_action_error())
    }

    /// The run a tick belongs to: a retired run fails the instance, and a new
    /// session of the same run is adopted.
    pub(super) fn adopt_run(&mut self, tick: &mut NativeTick<'_>) -> Result<(), ScriptFailure> {
        let current = tick.cx.run();
        if current.slot != self.run.slot || current.run != self.run.run {
            let failure = self.fail("stale-run", "the Grinch instance belongs to a retired run");
            self.publish(tick);
            return Err(failure);
        }
        if current.session != self.run.session {
            self.run = current;
            self.invalidate();
            self.dirty = true;
        }
        Ok(())
    }

    /// A tick with nothing to do: the scan is invalidated and the state published.
    pub(super) fn idle_tick(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScriptFlow, ScriptFailure> {
        self.invalidate();
        self.publish(tick);
        Ok(ScriptFlow::Continue)
    }

    /// Whether an open modal or dialogue holds a phase that waits on no modal.
    pub(super) fn modal_blocks_scan(&self, tick: &NativeTick<'_>) -> bool {
        let modal = tick
            .cx
            .snapshot()
            .main_modal()
            .is_some_and(|modal| modal.value.root >= 0)
            || tick
                .cx
                .snapshot()
                .chat_modal()
                .is_some_and(|modal| modal.value.root >= 0)
            || tick
                .cx
                .snapshot()
                .count_dialog_open()
                .is_some_and(|open| open.value)
            || tick
                .cx
                .snapshot()
                .bank_session()
                .is_some_and(|bank| bank.value.open);
        modal
            && matches!(
                self.phase,
                Phase::AwaitReady | Phase::Scan | Phase::Idle(..)
            )
            && !self.bank_required
    }

    /// Advance the phase machine while this tick still has transitions to spend.
    pub(super) fn drive(
        &mut self,
        tick: &mut NativeTick<'_>,
        watch: Watch,
    ) -> Result<(), ScriptFailure> {
        loop {
            if !tick.cx.charge_transition() {
                break;
            }
            let previous = std::mem::discriminant(&self.phase);
            let starting_return = matches!(self.phase, Phase::Return(None));
            self.advance(tick, watch)?;
            if !tick.cx.may_continue_this_tick() {
                break;
            }
            let started_child = previous != std::mem::discriminant(&self.phase)
                && matches!(self.phase, Phase::Take { .. } | Phase::Bank(_))
                || starting_return && matches!(self.phase, Phase::Return(Some(_)));
            if starting_return && matches!(self.phase, Phase::Return(None)) {
                break;
            }
            if !started_child && !matches!(self.phase, Phase::Scan | Phase::Return(None)) {
                break;
            }
        }
        Ok(())
    }
}
