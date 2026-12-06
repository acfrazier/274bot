use super::*;

/// The script action one lifecycle cycle boundary applies to every slot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CycleAction {
    Stop,
    Start,
}

impl Run {
    /// Advance the observation window. `Ok(false)` holds the poll open because
    /// q4 frame deliveries are still pending; `Ok(true)` lets the poll sample.
    pub(super) fn observe_window(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
        flags: PollFlags,
    ) -> Result<bool, String> {
        if self.q4_frame_arm.is_some() && self.teardown.is_none() {
            self.drive_q4_observing(play, now, observing, flags.sample_due)?;
        }
        if self.config.workload == Workload::Lifecycle
            && self.teardown.is_none()
            && observing.elapsed() < self.config.observe
        {
            self.drive_lifecycle_cycle(play, observing, flags.gatherer_fleet)?;
        }
        if observing.elapsed() >= self.config.observe && self.teardown.is_none() {
            return self.finish_observe_window(play, now, flags.gatherer_fleet);
        }
        Ok(true)
    }

    /// Drive the q4 lifecycle and check the running-script count and the
    /// removal-cell delivery against it.
    fn drive_q4_observing(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
        sample_due: bool,
    ) -> Result<(), String> {
        self.drive_q4_lifecycle(play, now, observing)?;
        let active_now = self
            .names
            .iter()
            .filter(|name| play.script_state(name) == script::RunState::Running)
            .count();
        if self
            .q4_expected_active()
            .is_some_and(|expected| active_now != expected)
        {
            return Err(format!(
                "q4_listener_probe_state_mismatch: cell={:?} active={active_now} expected={:?}",
                self.q4_frame_cell,
                self.q4_expected_active()
            ));
        }
        if self.q4_frame_cell == Some(Q4FrameCell::Removal)
            && sample_due
            && frame_delivery_removal_stable(&self.names) == Some(false)
        {
            return Err("q4_listener_delivered_after_removal".into());
        }
        Ok(())
    }

    /// Stop or start every script at each lifecycle cycle boundary (one cycle
    /// per minute of observation, alternating).
    fn drive_lifecycle_cycle(
        &mut self,
        play: &Play,
        observing: Instant,
        gatherer_fleet: bool,
    ) -> Result<(), String> {
        let cycle = observing.elapsed().as_secs() / 60;
        let should_stop = cycle % 2 == 1;
        if cycle != self.lifecycle_cycle {
            let action = if should_stop {
                CycleAction::Stop
            } else {
                CycleAction::Start
            };
            self.cycle_scripts(play, action, gatherer_fleet)?;
            self.stopped = should_stop;
            self.lifecycle_cycle = cycle;
        }
        Ok(())
    }

    fn cycle_scripts(
        &self,
        play: &Play,
        action: CycleAction,
        gatherer_fleet: bool,
    ) -> Result<(), String> {
        for name in &self.names {
            if action == CycleAction::Stop {
                if gatherer_fleet {
                    crate::memory_diagnostics::gatherer_planned_stop(name);
                }
                play.script_stop(name);
            } else {
                let admitted = self.start_script(play, name)?;
                if gatherer_fleet {
                    if !admitted {
                        return Err(format!("gatherer_lifecycle_start_not_admitted:{name}"));
                    }
                    crate::memory_diagnostics::gatherer_planned_start(name);
                }
            }
        }
        Ok(())
    }

    /// Close the observation window: validate the gatherer and q4 end state,
    /// write the end row, and stop every script. Returns `Ok(false)` when q4
    /// frame deliveries are still pending.
    fn finish_observe_window(
        &mut self,
        play: &Play,
        now: Instant,
        gatherer_fleet: bool,
    ) -> Result<bool, String> {
        if gatherer_fleet
            && !self.stopped
            && !matches!(
                crate::memory_diagnostics::gatherer_verdict_current(),
                Some(crate::memory_diagnostics::GathererVerdict::Pass { .. })
            )
        {
            return Err("gatherer_restart_incomplete_at_observe_end".into());
        }
        if self.q4_frame_arm.is_some() && !frame_delivery_pending_zero() {
            return Ok(false);
        }
        if self.q4_frame_arm.is_some() {
            self.validate_q4_cell_end(play)?;
        }
        self.write_qualification(play, "observe-end")?;
        #[cfg(feature = "memory-profile")]
        {
            self.work_eat_threshold_capture = Some(close_work_observation(&self.names));
        }
        for name in &self.names {
            play.script_stop(name);
        }
        self.stopped = true;
        self.teardown = Some(now);
        Ok(true)
    }
}
