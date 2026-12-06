use super::*;

impl Run {
    /// The pause cell: request the pause, observe it paused, request the
    /// resume, then observe it resumed.
    pub(super) fn drive_q4_pause(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
    ) -> Result<(), String> {
        self.request_q4_pause(play, now, observing)?;
        self.observe_q4_paused(play, now)?;
        self.request_q4_resume(play, now)?;
        self.observe_q4_resumed(play, now)
    }

    fn request_q4_pause(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
    ) -> Result<(), String> {
        let elapsed = now.duration_since(observing);
        if self.q4_pause_request_at.is_none() && elapsed >= Q4_PAUSE_AFTER {
            if !self.q4_scripts_are(play, script::RunState::Running) {
                return Err("q4_pause_started_from_nonrunning_script".into());
            }
            self.record_q4_lifecycle_event(play, now, "pause_requested");
            for name in &self.names {
                play.script_pause(name);
            }
            self.q4_pause_request_at = Some(now);
        }
        Ok(())
    }

    fn observe_q4_paused(&mut self, play: &Play, now: Instant) -> Result<(), String> {
        if let Some(requested) = self.q4_pause_request_at {
            if self.q4_pause_started_at.is_none() {
                if self.q4_scripts_are(play, script::RunState::Paused) {
                    self.q4_pause_started_at = Some(now);
                    self.q4_pause_counts = Some(
                        frame_delivery_observations(&self.names)
                            .ok_or("q4_pause_counters_unavailable")?,
                    );
                    self.record_q4_lifecycle_event(play, now, "paused");
                } else if now.duration_since(requested) >= Q4_PAUSE_RESUME_TIMEOUT {
                    return Err("q4_pause_state_not_observed".into());
                }
            }
        }
        Ok(())
    }

    fn request_q4_resume(&mut self, play: &Play, now: Instant) -> Result<(), String> {
        if let Some(paused_at) = self.q4_pause_started_at {
            if self.q4_pause_resume_requested_at.is_none()
                && now.duration_since(paused_at) >= Q4_PAUSE_FOR
            {
                if !self.q4_scripts_are(play, script::RunState::Paused) {
                    return Err("q4_script_left_paused_state_before_resume".into());
                }
                // Operator pause parks ScriptRunner work, not BotHost
                // frames: `BotHost.onFrame` fires every client loop
                // (`BotHost.ts:48-55`) and AccountLeveler checks
                // `ScriptRunner.state` itself, so every bot keeps
                // receiving frames.
                let before = self
                    .q4_pause_counts
                    .as_ref()
                    .ok_or("q4_pause_counters_unavailable")?;
                let during = frame_delivery_observations(&self.names)
                    .ok_or("q4_pause_counters_unavailable")?;
                if before
                    .iter()
                    .any(|(name, observation)| delivered_no_later_than(&during, name, observation))
                {
                    return Err("q4_listener_not_delivered_while_script_paused".into());
                }
                self.record_q4_lifecycle_event(play, now, "resume_requested");
                for name in &self.names {
                    play.script_resume(name);
                }
                self.q4_pause_resume_requested_at = Some(now);
            }
        }
        Ok(())
    }

    fn observe_q4_resumed(&mut self, play: &Play, now: Instant) -> Result<(), String> {
        if let Some(requested) = self.q4_pause_resume_requested_at {
            if self.q4_resume_counts.is_none() {
                if self.q4_scripts_are(play, script::RunState::Running) {
                    self.q4_resume_counts = Some(
                        frame_delivery_observations(&self.names)
                            .ok_or("q4_resume_counters_unavailable")?,
                    );
                    self.record_q4_lifecycle_event(play, now, "resumed");
                } else if now.duration_since(requested) >= Q4_PAUSE_RESUME_TIMEOUT {
                    return Err("q4_resume_state_not_observed".into());
                }
            }
        }
        Ok(())
    }

    /// The stop cell: request the stop once, then observe every slot idle.
    pub(super) fn drive_q4_stop(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
    ) -> Result<(), String> {
        self.request_q4_stop(play, now, observing)?;
        self.observe_q4_stopped(play, now)
    }

    fn request_q4_stop(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
    ) -> Result<(), String> {
        if self.q4_stop_counts.is_none() && now.duration_since(observing) >= Q4_STOP_AFTER {
            if !self.q4_scripts_are(play, script::RunState::Running) {
                return Err("q4_stop_started_from_nonrunning_script".into());
            }
            self.record_q4_lifecycle_event(play, now, "stop_requested");
            for name in &self.names {
                play.script_stop(name);
            }
            // A Load slot reaps its isolate asynchronously, and a
            // Stopping slot gets no client frame, so these counts are
            // final.
            self.q4_stop_counts = Some(
                frame_delivery_observations(&self.names).ok_or("q4_stop_counters_unavailable")?,
            );
            self.q4_stop_requested_at = Some(now);
        }
        Ok(())
    }

    fn observe_q4_stopped(&mut self, play: &Play, now: Instant) -> Result<(), String> {
        if let Some(requested) = self.q4_stop_requested_at {
            if self.q4_scripts_are(play, script::RunState::Idle) {
                self.q4_stop_requested_at = None;
                self.record_q4_lifecycle_event(play, now, "stopped");
            } else if now.duration_since(requested) >= Q4_STOP_IDLE_TIMEOUT {
                return Err("q4_script_idle_state_not_observed_after_stop".into());
            }
        }
        Ok(())
    }
}
