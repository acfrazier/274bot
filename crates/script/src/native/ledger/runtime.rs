//! Per-run runtime view: override and tick-budget state of the native ledger.

use super::*;

#[derive(Default)]
pub(crate) struct Runtime {
    pub ledger: Option<Box<Ledger>>,
    pub budget: TickBudget,
    pub clock: ActiveClock,
    /// Observed game ticks that elapsed while the run was eligible to act
    /// ([`EligibleTicks`]).
    pub eligible_ticks: EligibleTicks,
    pub observed_walk_outcome: ObservedWalkOutcome,
    /// The latest manual takeover sequence consumed by Resume.
    pub takeover_consumed_seq: u64,
    /// One confirmed native gameplay change, fenced to its run and session.
    pub pending_note_progress: Option<RunKey>,
    /// Lazily allocated native and compatibility run-policy state.
    pub run_policy: Option<Box<NativeRunPolicyState>>,
}

impl Runtime {
    /// Record whether the run is eligible to act: the owner's active clock
    /// and its eligible observed ticks open and close together.
    pub fn observe_eligibility(&mut self, now: Instant, eligible: bool) {
        self.clock.observe(now, eligible);
        self.eligible_ticks.set_open(eligible);
    }

    pub fn revoke(&mut self) {
        if let Some(ledger) = &mut self.ledger {
            ledger.revoke();
        }
        if let Some(run_policy) = &mut self.run_policy {
            run_policy.revoke();
        }
        self.clear_note_progress();
    }

    pub fn clear_note_progress(&mut self) {
        self.pending_note_progress = None;
    }
    /// Consume the currently observed manual takeover when the slot resumes.
    pub fn consume_manual_takeover(&mut self) {
        self.takeover_consumed_seq = self.observed_walk_outcome.seq();
    }

    /// Consume the one pending stamp, even when it belongs to an old
    /// run/session. A stale marker is never carried into the current run.
    pub fn take_note_progress(&mut self, run: RunKey) -> bool {
        self.pending_note_progress.take() == Some(run)
    }

    /// The live modal wait of this runtime's owner, sampled at `now` on the
    /// owner's own active clock: the clock its machines read as
    /// `ActionContext::active_now` (`slot/compiled.rs:411`).
    pub fn modal_wait_tick(&mut self, now: Instant, tick: u64) -> Option<(NonZeroU64, u64)> {
        let active_now = self.clock.now(now).as_duration();
        self.ledger.as_mut()?.modal_wait_tick(active_now, tick)
    }

    /// The live quiet read of this runtime's owner, sampled at `now` on the
    /// owner's own clocks, as [`Self::modal_wait_tick`].
    pub fn quiet_read_wait(&mut self, now: Instant, tick: u64) -> Option<(QuietReadOwner, u64)> {
        let active_now = self.clock.now(now).as_duration();
        self.ledger.as_mut()?.quiet_read_wait(now, active_now, tick)
    }

    /// Record the latest host-observed game tick without advancing native
    /// action budgets. Policy deadlines remain observable while a script is
    /// paused and therefore not receiving native frames.
    pub fn observe_run_policy_tick(&mut self, tick: u64) {
        if let Some(run_policy) = &mut self.run_policy {
            run_policy.observe_tick(tick);
        }
    }

    /// The live native overlay for this exact compiled run/session, sampled
    /// against the same active clock used by native waits.
    pub fn run_policy_override(
        &mut self,
        current_run: Option<RunKey>,
        now: Instant,
    ) -> Option<api::run_policy::RunPolicyOverride> {
        let active_now = self.clock.now(now).as_duration();
        self.run_policy
            .as_mut()?
            .override_for(current_run, active_now)
    }
}
