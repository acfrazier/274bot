//! Provisioner state: reset, status, and the read-only views other modules take.
use super::{BankLease, CompiledProvisioning};
use super::{ProvisionPhase, ProvisionStatus, Provisioner, Status, UnmetNeed};
use crate::acquire::plan::UnmetCause;
use crate::acquire::run::AcquireRun;
use crate::native::NativeActions;
use std::sync::Arc;
use std::time::Duration;

impl Provisioner {
    /// Stops this provisioner's runs. It sends nothing. A lease that a frame
    /// showed open stays: that bank is still open and still ours. A trip that
    /// was cancelled before any frame showed its bank open owns nothing.
    pub fn cancel(&mut self) {
        self.bank_run = None;
        self.survival_bank = false;
        self.acquire_run = None;
        self.preparation.gear_run = None;
        self.preparation.food = None;
        self.closer.cancel();
        self.in_session = false;
        self.opening = false;
        self.predicate_scan = false;
        self.bank_lent = false;
        self.acquire_finished = false;
        self.set_status(
            ProvisionPhase::Idle,
            None,
            0,
            0,
            None,
            self.status.bank_known,
        );
    }

    /// A fight ended for want of food: the stage's survival supplies are
    /// planned and withdrawn again. A stage whose bank was refused stays
    /// final, so an unreachable bank never restarts the trip.
    pub fn rearm_survival_stage(&mut self) {
        if self.preparation.survival_refused_stage != self.survival_stage {
            self.survival_stage = usize::MAX;
        }
    }

    pub fn reset(&mut self, actions: &mut NativeActions) {
        if let Some(mut run) = self.bank_run.take() {
            run.cancel(actions);
        }
        if let Some(mut run) = self.acquire_run.take() {
            run.cancel(actions);
        }
        if let Some(mut run) = self.preparation.gear_run.take() {
            run.cancel(actions);
        }
        self.preparation.gear_stage = usize::MAX;
        self.survival_stage = usize::MAX;
        self.preparation.survival_refused_stage = usize::MAX;
        self.preparation.food = None;
        self.survival_bank = false;
        self.supply_want = None;
        self.closer.cancel();
        self.in_session = false;
        self.opening = false;
        self.predicate_scan = false;
        self.bank_lent = false;
        self.acquire_finished = false;
        self.preparation.path = None;
        self.set_coin_drawn(false);
        self.set_carry_drawn(0);
        self.attempts = 0;
        self.preparation.unmet_logged.clear();
        self.set_status(ProvisionPhase::Idle, None, 0, 0, None, false);
    }

    pub fn status(&self) -> ProvisionStatus<'_> {
        ProvisionStatus {
            phase: self.status.phase,
            item: self.status.item.as_deref(),
            need: self.status.need,
            pack: self.status.pack,
            bank: self.status.bank,
            bank_known: self.status.bank_known,
            attempts: self.status.attempts,
        }
    }

    pub(in crate::quester) fn bank_phase(&self) -> Option<ProvisionPhase> {
        let bank_trip = self.bank_run.is_some() && self.status.phase != ProvisionPhase::Acquiring;
        (bank_trip || self.preparation.gear_run.is_some() || self.closer.active())
            .then_some(self.status.phase)
    }

    pub(in crate::quester) fn bank_starts(&self) -> u32 {
        self.bank_starts
    }

    /// This provisioner's trips are running, or its close of their bank is.
    pub(in crate::quester) fn session_open(&self) -> bool {
        self.in_session
    }

    /// The bank this provisioner's trips opened, while a frame last showed it open.
    pub(in crate::quester) fn bank_lease(&self) -> Option<BankLease> {
        self.lease
    }

    /// Hands the lease of an ended session to the queue runner, which closes
    /// it. `None` while a session is running: the provisioner closes that one.
    pub(in crate::quester) fn take_unowned_lease(&mut self) -> Option<BankLease> {
        if self.in_session {
            None
        } else {
            self.bank_lent = false;
            self.lease.take()
        }
    }

    /// Names whether the step provisioning returns to is an authored `bank`
    /// step, so a predicate scan's open bank can be left open for it.
    pub(in crate::quester) fn set_next_step_banks(&mut self, banks: bool) {
        self.next_step_banks = banks;
    }

    /// The last session ended `Ready` with its bank left open for the
    /// `bank` step that follows; the lease is still this provisioner's.
    pub(in crate::quester) fn bank_lent(&self) -> bool {
        self.bank_lent && self.lease.is_some()
    }

    pub(in crate::quester) fn take_trace_event(
        &mut self,
    ) -> Option<crate::quester::compile::StepTraceEvent> {
        self.acquire_run.as_mut()?.take_trace_event()
    }

    /// Prayers the acquisition run raised, so a survival cancel can still
    /// clear them after it drops the run.
    pub(in crate::quester) fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        self.acquire_run
            .as_ref()
            .map_or_else(crate::combat::RaisedPrayers::empty, |run| {
                run.prayer_cleanup()
            })
    }

    pub fn status_revision(&self) -> u64 {
        self.revision
    }

    pub fn coin_drawn(&self) -> bool {
        self.coin_drawn
    }

    pub fn carry_drawn(&self) -> u64 {
        self.carry_drawn
    }

    /// A bank or acquisition run is live and may own an open dialogue.
    pub(in crate::quester) fn run_live(&self) -> bool {
        self.bank_run.is_some()
            || self.closer.active()
            || self.preparation.gear_run.is_some()
            || (self.acquire_run.is_some() && !self.acquire_finished)
    }

    pub(in crate::quester) fn has_run(&self) -> bool {
        self.bank_run.is_some() || self.acquire_run.is_some() || self.preparation.gear_run.is_some()
    }

    pub(in crate::quester) fn transfer_in_flight(&self) -> bool {
        self.bank_run
            .as_deref()
            .is_some_and(AcquireRun::transfer_in_flight)
            || self
                .acquire_run
                .as_ref()
                .is_some_and(|run| run.transfer_in_flight())
            || self
                .preparation
                .gear_run
                .as_ref()
                .is_some_and(|run| run.transfer_in_flight())
    }

    pub(in crate::quester) fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.bank_run {
            run.interrupt_transfer(actions);
        } else if let Some(run) = &mut self.acquire_run {
            run.interrupt_transfer(actions);
        } else if let Some(run) = &mut self.preparation.gear_run {
            run.interrupt_transfer(actions);
        }
    }

    pub fn needs_progress_read(&self) -> bool {
        self.acquire_run
            .as_ref()
            .is_some_and(|run| run.needs_progress_read())
    }

    pub fn progress_read_completed(&mut self, now: Duration) {
        if let Some(run) = self.acquire_run.as_mut() {
            run.progress_read_completed(now);
        }
    }

    /// One `info` line for each optional need that provisioning leaves unmet
    /// while it returns `Ready`. A repeat of the same shortfall logs nothing.
    pub(in crate::quester) fn log_unmet(
        &mut self,
        plan: &CompiledProvisioning,
        unmet: &[UnmetNeed],
    ) {
        if self.preparation.unmet_logged.as_slice() == unmet {
            return;
        }
        for need in unmet {
            if self.preparation.unmet_logged.contains(need) {
                continue;
            }
            if need.cause == UnmetCause::AssessmentUnavailable && need.need == 0 {
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "quester {}: provisioning ready with an optional need unmet: {} (target unavailable)",
                    plan.path.0,
                    need.item,
                );
                continue;
            }
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "quester {}: provisioning ready with an optional need unmet: {} needs {}, holds {}, short {} ({})",
                plan.path.0,
                need.item,
                need.need,
                need.have,
                need.need.saturating_sub(need.have),
                need.cause
            );
        }
        self.preparation.unmet_logged = unmet.to_vec();
    }

    pub(in crate::quester) fn set_coin_drawn(&mut self, drawn: bool) {
        if self.coin_drawn != drawn {
            self.coin_drawn = drawn;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(in crate::quester) fn set_carry_drawn(&mut self, drawn: u64) {
        if self.carry_drawn != drawn {
            self.carry_drawn = drawn;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(in crate::quester) fn set_carry_latch(&mut self, index: u8) {
        self.set_carry_drawn(self.carry_drawn | (1u64 << index));
    }

    pub(in crate::quester) fn set_status(
        &mut self,
        phase: ProvisionPhase,
        item: Option<Arc<str>>,
        need: i32,
        pack: i32,
        bank: Option<i32>,
        bank_known: bool,
    ) {
        let next = Status {
            phase,
            item,
            need,
            pack,
            bank,
            bank_known,
            attempts: self.attempts,
        };
        if self.status != next {
            self.status = next;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}
