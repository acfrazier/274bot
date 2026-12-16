use super::*;

mod lifecycle;
mod sample;
mod seeds;

/// Counts one poll reached, shared by the phase checks and the sample row.
#[derive(Clone, Copy)]
pub(super) struct PollTally {
    pub(super) ready: usize,
    pub(super) active: usize,
    pub(super) seeded: usize,
    pub(super) proved: usize,
}

/// The per-poll gates that the window and sampling checks share.
#[derive(Clone, Copy)]
pub(super) struct PollFlags {
    pub(super) gatherer_fleet: bool,
    pub(super) sample_due: bool,
}

impl Run {
    /// Drive warmup/observe/lifecycle. `Ok(true)` when teardown finished. A
    /// failure is recorded per slot before it is returned, because both
    /// frontends exit on it.
    pub fn poll(&mut self, play: &Play) -> Result<bool, String> {
        let result = self.poll_inner(play, None);
        if let Err(error) = &result {
            self.record_failure(play, error);
        }
        result
    }

    /// Sample the headed owner's real mailboxes only when a benchmark row is due.
    #[cfg(feature = "render-diagnostics")]
    pub fn poll_with_render_samples(
        &mut self,
        play: &Play,
        mut sample: impl FnMut(&str) -> Option<serde_json::Value>,
    ) -> Result<bool, String> {
        let result = self.poll_inner(play, Some(&mut sample));
        if let Err(error) = &result {
            self.record_failure(play, error);
        }
        result
    }

    /// Put a test run at the terminal observation boundary without a live server.
    #[cfg(feature = "test-support")]
    pub fn finish_for_test(&mut self) {
        self.teardown = Some(Instant::now());
        self.config.teardown = Duration::ZERO;
    }

    fn poll_inner(
        &mut self,
        play: &Play,
        render_sample: Option<&mut RenderHeadSample<'_>>,
    ) -> Result<bool, String> {
        let now = Instant::now();
        let sample_due = self
            .last_sample
            .is_none_or(|sample| now.duration_since(sample) >= Duration::from_secs(1));
        if self.q4_frame_arm.is_some() && sample_due {
            self.check_q4_bank_rows()?;
        }
        let ready = self.observe_ready(play, now);

        let gatherer_fleet = self.is_gatherer_fleet();
        let gatherer_active = gatherer_fleet && self.teardown.is_none();
        if gatherer_active {
            self.report_gatherer_native(play);
        }
        let (seeded, mut proved) = if self.config.workload != Workload::Idle {
            self.drive_seeds(play, gatherer_fleet)?
        } else {
            (0, 0)
        };
        if gatherer_active {
            proved = self.gatherer_proved(play)?;
        }

        let active = self
            .names
            .iter()
            .filter(|name| play.script_state(name) == script::RunState::Running)
            .count();
        let tally = PollTally {
            ready,
            active,
            seeded,
            proved,
        };
        let flags = PollFlags {
            gatherer_fleet,
            sample_due,
        };
        if !self.advance_window(play, now, tally, flags)? {
            return Ok(false);
        }

        if sample_due {
            self.write_sample(play, now, render_sample, tally)?;
            self.last_sample = Some(now);
        }

        let finished = self
            .teardown
            .is_some_and(|t| t.elapsed() >= self.config.teardown);
        Ok(finished)
    }

    /// Qualification, the start of observation, and the observation window.
    /// `Ok(false)` holds the poll open without sampling.
    fn advance_window(
        &mut self,
        play: &Play,
        now: Instant,
        tally: PollTally,
        flags: PollFlags,
    ) -> Result<bool, String> {
        let established = self.workload_established(tally) && self.q4_bank_rows_ready();
        self.mark_qualified(now, established);

        let phase_gated = self.phase_gated();
        let phase_ready = self.gameplay_phase_ready(phase_gated)?;
        let frame_boundary_ready = self.observing.is_some()
            || self.q4_frame_arm.is_none()
            || frame_delivery_pending_zero();
        self.check_qualify_timeout(tally, flags, phase_gated)?;
        if self.observing.is_none()
            && phase_ready
            && frame_boundary_ready
            && self
                .qualification_complete
                .is_some_and(|t| t.elapsed() >= self.config.warmup)
        {
            self.begin_observing(play, now, established)?;
        }
        match self.observing {
            Some(observing) => self.observe_window(play, now, observing, flags),
            None => Ok(true),
        }
    }

    /// Record the q4 full-bank row set on the first sample, and fail closed
    /// when it changes while observing.
    fn check_q4_bank_rows(&mut self) -> Result<(), String> {
        let observed_rows = frame_delivery_bank_rows(&self.names);
        if self.observing.is_some() {
            if observed_rows != self.q4_bank_rows {
                return Err(format!(
                    "q4_full_bank_rows_changed: expected={:?} observed={observed_rows:?}",
                    self.q4_bank_rows
                ));
            }
        } else {
            self.q4_bank_rows = observed_rows;
        }
        Ok(())
    }

    /// Whether the q4 full-bank rows are known (always true without a q4 arm).
    fn q4_bank_rows_ready(&self) -> bool {
        self.q4_frame_arm.is_none() || self.q4_bank_rows.is_some()
    }

    /// Feed the readiness latch and the all-ingame clock; returns the number
    /// of slots ready this poll.
    fn observe_ready(&mut self, play: &Play, now: Instant) -> usize {
        let statuses = play.statuses();
        self.ready_latch.observe(&statuses, now);
        let ready = statuses
            .iter()
            .filter(|s| s.ingame && s.scene_state == 2)
            .count();
        self.observe_readiness(ready, now);
        ready
    }

    /// Report the gatherer's native script status for every slot.
    fn report_gatherer_native(&self, play: &Play) {
        if let Some(selected) = play.game_data() {
            if let Some(catalog) = api::gather_methods::cached(&selected) {
                crate::memory_diagnostics::gatherer_catalog(catalog);
            }
        }
        for name in &self.names {
            let native_status = play.script_native_status(name);
            crate::memory_diagnostics::gatherer_native_status(
                name,
                play.script_state(name),
                native_status.as_deref(),
            );
            if let Some(error) = play.script_last_error(name) {
                crate::memory_diagnostics::gatherer_script_error(name, &error);
            }
        }
    }

    /// The gatherer's verdict for this poll. Returns the proved count.
    fn gatherer_proved(&mut self, play: &Play) -> Result<usize, String> {
        match crate::memory_diagnostics::gatherer_verdict_current() {
            Some(crate::memory_diagnostics::GathererVerdict::Pending) => Ok(0),
            Some(crate::memory_diagnostics::GathererVerdict::Pass { .. }) => Ok(self.config.n),
            Some(crate::memory_diagnostics::GathererVerdict::Fail(error)) => {
                if self.diagnostics {
                    self.write_diagnostics(play, Some(&error))?;
                }
                Err(error)
            }
            None => Err("gatherer_missing_evidence:collector_unavailable".into()),
        }
    }

    /// Whether the workload has reached its established state this poll.
    fn workload_established(&self, tally: PollTally) -> bool {
        if self.config.workload == Workload::SeededIdle {
            tally.ready == self.config.n && tally.seeded == self.config.n && tally.active == 0
        } else if self.card.is_none() {
            tally.ready == self.config.n
        } else {
            tally.ready == self.config.n
                && tally.seeded == self.config.n
                && tally.proved == self.config.n
                && tally.active == self.config.n
        }
    }

    /// Stamp the qualification time once the workload is established.
    fn mark_qualified(&mut self, now: Instant, established: bool) {
        if self.qualification_complete.is_none() && established {
            if let Some(all_ingame) = self.all_ingame {
                self.qualification_complete = Some(qualification_timestamp(
                    self.config.workload,
                    all_ingame,
                    now,
                ));
                if self.config.workload != Workload::Idle {
                    self.gameplay_phases
                        .lock()
                        .expect("gameplay_phases mutex poisoned")
                        .arm();
                }
            }
        }
    }

    /// Whether the gameplay phase clock gates observation.
    fn phase_gated(&self) -> bool {
        self.gameplay_phases
            .lock()
            .expect("gameplay_phases mutex poisoned")
            .rule
            != PhaseRule::Ungated
    }

    /// Whether the gameplay phase has been reached (always true when ungated
    /// or while already observing).
    fn gameplay_phase_ready(&self, phase_gated: bool) -> Result<bool, String> {
        if self.observing.is_none() && phase_gated {
            self.gameplay_phases
                .lock()
                .expect("gameplay_phases mutex poisoned")
                .ready(warmup_game_ticks(self.config.warmup))
        } else {
            Ok(true)
        }
    }

    /// Fail the run when the qualification phase or time bound is exceeded.
    fn check_qualify_timeout(
        &self,
        tally: PollTally,
        flags: PollFlags,
        phase_gated: bool,
    ) -> Result<(), String> {
        let qualify_bound = if self.scenario_name.as_deref() == Some("duel_arena") {
            DUEL_FLEET_DEADLINE
        } else {
            Duration::from_secs(1800)
        };
        if phase_gated && self.observing.is_none() && self.started.elapsed() > qualify_bound {
            return Err("phase_not_reached:qualification_timeout".into());
        }
        if self.qualification_complete.is_none() && self.started.elapsed() > qualify_bound {
            if flags.gatherer_fleet {
                return Err("gatherer_missing_evidence:qualification_timeout".into());
            }
            return Err(format!(
                "blocked: ready={} seeded={} proved={} wanted={} ever_ready={}",
                tally.ready,
                tally.seeded,
                tally.proved,
                self.config.n,
                self.ready_latch.ever()
            ));
        }
        Ok(())
    }

    /// Start the observation window once warmup has elapsed.
    fn begin_observing(
        &mut self,
        play: &Play,
        now: Instant,
        established: bool,
    ) -> Result<(), String> {
        if !established {
            return Err("workload did not remain ready through warmup".into());
        }
        self.write_qualification(play, "observe-start")?;
        #[cfg(feature = "memory-profile")]
        for name in &self.names {
            crate::work_oracle_profile::begin_window(name);
        }
        self.observing = Some(now);
        Ok(())
    }
}
