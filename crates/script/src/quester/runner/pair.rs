//! Quest-pair admission.

use super::*;
use crate::native::ActionError;
use crate::quester::compile::StepContext;
use std::task::Poll;

impl Quester {
    pub(super) fn pair_step_active(&self) -> bool {
        self.step.is_some()
            && self
                .current_step()
                .is_some_and(|step| step.kind.as_ref() == "partner")
    }

    pub(super) fn pair_work_pending(&self) -> bool {
        self.pair_admission_since.is_some()
            || self.pair_admission.is_some()
            || self.pair_begin_since.is_some()
            || self.pair_step_active()
    }

    fn wait_for_pair_admission(&mut self, now: Duration) -> bool {
        let _ = self.pair_admission_since.get_or_insert(now);
        self.waiting = Some(("Partner admission", Arc::clone(&self.path.id.0)));
        self.dirty = true;
        false
    }

    fn fail_pair_admission(&mut self, error: ActionError) -> bool {
        self.pair_admission = None;
        self.pair_admission_since = None;
        self.waiting = None;
        self.record_failure(error);
        self.parked = true;
        false
    }

    pub(super) fn admit_pair(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if self.path.partner.is_none() {
            return true;
        }
        if self.pair_admitted {
            self.pair_admission_since = None;
            return true;
        }

        let now = tick.cx.active_now();
        if self
            .pair_admission_since
            .is_some_and(|since| now.saturating_sub(since) >= PAIR_ADMISSION_TIMEOUT)
        {
            return self.fail_pair_admission(ActionError::Blocked(Arc::from(
                "partner admission timed out; Stop and Start both accounts",
            )));
        }
        match self.pair_admission_gates(tick, now) {
            Some(outcome) => outcome,
            None => self.poll_pair_admission(tick, now),
        }
    }

    /// The reads and the begin that must settle before the admission run is
    /// polled. `Some` ends this tick's admission with that outcome.
    fn pair_admission_gates(
        &mut self,
        tick: &mut NativeTick<'_>,
        now: std::time::Duration,
    ) -> Option<bool> {
        self.read_pair_settings(tick, now)
            .or_else(|| self.read_gang(tick))
            .or_else(|| {
                if self.pair_admission.is_none() {
                    self.begin_pair_admission(tick, now)
                } else {
                    None
                }
            })
    }

    /// Reads the partner's settings. `None` when they are readable.
    fn read_pair_settings(
        &mut self,
        tick: &mut NativeTick<'_>,
        now: std::time::Duration,
    ) -> Option<bool> {
        let result = tick
            .pairs
            .ok_or_else(|| {
                ActionError::Unavailable(Arc::from(
                    "partner capability is not installed in this Play",
                ))
            })
            .and_then(|port| {
                port.settings(tick.cx.run())
                    .map_err(super::super::pair::PairError::action)
            });
        match result {
            Ok(_) => None,
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                Some(self.wait_for_pair_admission(now))
            }
            Err(error) => Some(self.fail_pair_admission(error)),
        }
    }

    /// Reads the gang while the partner's gang is not yet known. `None` when
    /// the gang is known or read.
    fn read_gang(&mut self, tick: &mut NativeTick<'_>) -> Option<bool> {
        if !tick
            .pairs
            .is_some_and(|port| port.gang(tick.cx.run()).is_err())
        {
            return None;
        }
        match self.gang_reader.poll(tick, &self.quests) {
            Poll::Pending => Some(false),
            Poll::Ready(Ok(_)) => None,
            Poll::Ready(Err(error)) => Some(self.fail_pair_admission(error)),
        }
    }

    /// Begins the partner admission run. `None` when it began.
    fn begin_pair_admission(
        &mut self,
        tick: &mut NativeTick<'_>,
        now: std::time::Duration,
    ) -> Option<bool> {
        let _ = self.pair_admission_since.get_or_insert(now);
        let result = super::super::families::partner::admission(&self.path).and_then(|plan| {
            let after = tick.cx.evidence();
            let mut cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after: after,
                banks: &self.banks,
                choices: &self.choices,
            };
            plan.begin(&mut cx)
        });
        match result {
            Ok(run) => {
                self.pair_admission = Some(run);
                None
            }
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                Some(self.wait_for_pair_admission(now))
            }
            Err(error) => Some(self.fail_pair_admission(error)),
        }
    }

    /// Polls the partner admission run in flight and settles the admission on
    /// its result.
    fn poll_pair_admission(&mut self, tick: &mut NativeTick<'_>, now: std::time::Duration) -> bool {
        let mut run = self
            .pair_admission
            .take()
            .expect("pair admission begins before polling");
        let result = {
            let after = tick.cx.evidence();
            let mut cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after: after,
                banks: &self.banks,
                choices: &self.choices,
            };
            run.poll(&mut cx)
        };
        match result {
            Poll::Pending => {
                self.pair_admission = Some(run);
                self.wait_for_pair_admission(now)
            }
            Poll::Ready(Ok(_)) => {
                self.pair_admitted = true;
                self.pair_admission_since = None;
                self.waiting = None;
                self.dirty = true;
                true
            }
            Poll::Ready(Err(error)) => self.fail_pair_admission(error),
        }
    }
}
