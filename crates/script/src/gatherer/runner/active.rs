use super::*;
use crate::acquire::run::AcquireRun;
use crate::acquire::AcquireReceipt;
use crate::acquire::{AcquireOutcome, OpenGate};
use crate::bank::PickKind;
use crate::gatherer::drop::DropBatch;
use crate::gatherer::gather::GatherRun;
use crate::gatherer::oneop::OneOp;
use crate::gatherer::RecoveryState;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick};
use crate::quester::prereq::walk::PrereqWalk;
use api::snapshot::WorldTile;
use std::sync::Arc;
use std::task::Poll;

/// Where an acquisition stands: its bank tile, access stand, stage and pick.
type AcquireProgress = (
    Option<WorldTile>,
    Option<WorldTile>,
    &'static str,
    Option<PickKind>,
);

fn acquire_progress(run: &AcquireRun) -> AcquireProgress {
    let (bank, access, stage, kind) = run.progress();
    (bank.map(|bank| bank.tile), access.copied(), stage, kind)
}

impl Gatherer {
    pub(super) fn poll_active(&mut self, tick: &mut NativeTick<'_>) {
        let active = std::mem::take(&mut self.active);
        if self.poll_taken(active, tick) {
            return;
        }
        if tick.cx.interaction_event_spent() {
            self.fence.seal();
        }
    }

    /// Polls the owner taken out of `self.active`. Returns true when the
    /// frame ends here, skipping the interaction-event fence.
    fn poll_taken(&mut self, active: Active, tick: &mut NativeTick<'_>) -> bool {
        match active {
            Active::None => {}
            Active::Gather(handle) => self.poll_gather(handle, tick),
            Active::Drop(handle) => self.poll_drop(handle, tick),
            Active::Walk(walk) => self.poll_walk(walk, tick),
            Active::EscapeWalk(handle) => self.poll_escape_walk(handle, tick),
            Active::Tend(handle) => self.poll_tend(handle, tick),
            Active::Acquire(run) => return self.poll_acquire(run, tick),
            Active::ParkClose(run) => self.poll_park_close(run, tick),
        }
        false
    }

    fn poll_gather(&mut self, handle: ActionHandle<GatherRun>, tick: &mut NativeTick<'_>) {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Gather(handle),
            Poll::Ready(Ok(result)) => {
                self.handle_gather(result, tick);
            }
            Poll::Ready(Err(error)) => {
                self.action_failure(error);
            }
        }
    }

    fn poll_drop(&mut self, handle: ActionHandle<DropBatch>, tick: &mut NativeTick<'_>) {
        let result = tick.actions.poll(&handle, &mut tick.cx);
        self.sync_dropped(tick);
        match result {
            Poll::Pending => self.active = Active::Drop(handle),
            Poll::Ready(Ok(result)) => {
                self.handle_drop(result, tick);
            }
            Poll::Ready(Err(error)) => {
                self.action_failure(error);
            }
        }
    }

    /// Credit observed empty slots on every poll, not just at batch
    /// completion: cancellation must not discard confirmed progress.
    fn sync_dropped(&mut self, tick: &mut NativeTick<'_>) {
        let dropped = tick.cx.retained().gather().dropped;
        if self.dropped != dropped {
            self.dropped = dropped;
            self.retained.dropped = dropped;
            self.dirty = true;
        }
    }

    fn poll_walk(&mut self, mut walk: PrereqWalk, tick: &mut NativeTick<'_>) {
        match walk.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::Walk(walk),
            Poll::Ready(Ok(result)) => {
                self.handle_walk(result, tick);
            }
            Poll::Ready(Err(error)) => {
                if self.retained.recovery == (RecoveryState::Pending { step: 5 }) {
                    self.fail("return-failed", format!("return-failed:{error:?}"));
                } else {
                    self.action_failure(error);
                }
            }
        }
    }

    fn poll_escape_walk(&mut self, handle: ActionHandle<Walk>, tick: &mut NativeTick<'_>) {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::EscapeWalk(handle),
            Poll::Ready(Ok(result)) => self.handle_walk(result, tick),
            Poll::Ready(Err(error)) => self.action_failure(error),
        }
    }

    fn poll_tend(&mut self, handle: ActionHandle<OneOp>, tick: &mut NativeTick<'_>) {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Tend(handle),
            Poll::Ready(Ok(settled)) if std::mem::take(&mut self.survival_tend) => {
                self.survival_click_settled(settled, tick);
            }
            Poll::Ready(Ok(settled)) => self.operation_settled(settled),
            Poll::Ready(Err(error)) => {
                if std::mem::take(&mut self.survival_tend) {
                    self.survival.record_settled(false, &tick.cx);
                }
                self.action_failure(error);
            }
        }
    }

    fn survival_click_settled(&mut self, settled: bool, tick: &mut NativeTick<'_>) {
        self.needs_validate = true;
        self.survival.record_settled(settled, &tick.cx);
        self.survival_deferred = true;
        if settled {
            self.set_event("survival operation settled");
        } else {
            // The engine drops a held click while the player is
            // delayed (`OpHeldHandler.ts:16-19`), for example in
            // the tick after a mining success's `p_delay(0)`
            // (`mining.rs2:139`). That is a deferral: the poll
            // after this one clicks again, and the interrupted
            // work resumes when survival wants nothing more.
            self.set_event("survival click not applied; clicking again");
        }
    }

    pub(super) fn operation_settled(&mut self, settled: bool) {
        if settled {
            self.scratch.oneop_misses = 0;
            self.scratch.transient_action_retries = 0;
            self.needs_validate = true;
            self.set_event("one operation settled");
        } else if self.scratch.oneop_misses < MAX_ONEOP_RETRIES {
            self.scratch.oneop_misses = self.scratch.oneop_misses.saturating_add(1);
            let attempt = self.scratch.oneop_misses;
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "gatherer-oneop-retry attempt={attempt}/{MAX_ONEOP_RETRIES}",
            );
            self.needs_validate = true;
            self.set_event("one operation did not settle; retrying");
        } else {
            self.fail(
                "oneop-failed",
                format!("one operation did not settle after {MAX_ONEOP_RETRIES} attempts"),
            );
        }
    }

    /// Returns true when the frame ends here (a survival interrupt settled
    /// or the deposit was refused as unbankable).
    fn poll_acquire(&mut self, mut run: Box<AcquireRun>, tick: &mut NativeTick<'_>) -> bool {
        let before = acquire_progress(&run);
        let result = run.poll(tick, OpenGate::Open);
        if self.survival_interrupting && run.take_interrupt_settled() {
            run.cancel(tick.actions);
            self.finish_survival_transfer();
            return true;
        }
        self.note_acquire_move(&run, before);
        match result {
            Poll::Pending | Poll::Ready(Err(ActionError::Held | ActionError::BudgetExhausted)) => {
                self.active = Active::Acquire(run);
                false
            }
            Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => self.acquire_done(receipt, tick),
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                self.fail(
                    "action-error",
                    "a Gatherer bank-only supply request selected a child",
                );
                false
            }
            Poll::Ready(Err(error)) => {
                self.acquire_failure(*run, error, tick);
                false
            }
        }
    }

    /// Mirrors a bank stage or access move into the status line.
    fn note_acquire_move(&mut self, run: &AcquireRun, before: AcquireProgress) {
        let (bank, access, stage, kind) = run.progress();
        let after = (bank.map(|bank| bank.tile), access.copied(), stage, kind);
        if before != after {
            self.dirty = true;
            if (before.0, before.1, before.3) != (after.0, after.1, after.3) {
                if let (Some(bank), Some(access), Some(kind)) = (bank, access, kind) {
                    self.bank_label = Arc::from(format!(
                        "{}; {kind:?}; access:{},{},{}",
                        bank.name, access.x, access.z, access.level,
                    ));
                }
            }
        }
    }

    /// Returns true when the frame ends here.
    fn acquire_done(&mut self, receipt: AcquireReceipt, tick: &mut NativeTick<'_>) -> bool {
        self.clear_transient_retries();
        self.retained.deposited = self.retained.deposited.saturating_add(receipt.deposited);
        if receipt.deposited > 0 && self.retained.recovery == RecoveryState::Idle {
            self.retained.haul_since_death = true;
        }
        self.scratch.kept_unbankable |= receipt.kept_unbankable;
        self.scratch.withdrew_supplies |= receipt.withdrew_any;
        self.sync_retained(tick);
        match self.trip {
            TripStep::Deposit => self.deposit_confirmed(tick),
            TripStep::Supply { return_to_work, .. } => {
                self.supply_closed(return_to_work, tick);
                false
            }
            _ => unreachable!("an acquisition belongs to a deposit or supply trip"),
        }
    }

    /// Returns true when the deposit was refused as unbankable.
    fn deposit_confirmed(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if self.scratch.kept_unbankable && tick.cx.snapshot().stock().pack_full() != Some(false) {
            self.deposit_failure(ActionError::BankDeposit(
                crate::bank::ops::DepositFailure::Unbankable,
            ));
            return true;
        }
        self.advance_trip(TripStep::Supply {
            return_to_work: true,
            deposit_products: false,
        });
        self.set_event("deposit confirmed");
        false
    }

    fn supply_closed(&mut self, return_to_work: bool, tick: &mut NativeTick<'_>) {
        self.scratch.needs = None;
        if self.retained.recovery == (RecoveryState::Pending { step: 3 }) {
            self.advance_trip(TripStep::Idle);
            self.advance_recovery(RecoveryState::Pending { step: 4 }, tick);
        } else if return_to_work {
            self.advance_trip(TripStep::Validate);
        } else {
            self.advance_trip(TripStep::Idle);
        }
        self.needs_validate = true;
        self.set_event("bank closed; validating equipment");
    }

    fn poll_park_close(&mut self, mut run: Box<AcquireRun>, tick: &mut NativeTick<'_>) {
        match run.poll(tick, OpenGate::Open) {
            Poll::Pending | Poll::Ready(Err(ActionError::Held | ActionError::BudgetExhausted)) => {
                self.active = Active::ParkClose(run);
            }
            Poll::Ready(Ok(AcquireOutcome::Done(_))) => self.dirty = true,
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                self.fail("action-error", "a park close selected a child");
            }
            Poll::Ready(Err(error)) => {
                self.acquire_failure(*run, error, tick);
            }
        }
    }
}
