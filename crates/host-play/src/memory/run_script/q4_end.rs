use super::*;

/// The zero-listener cell: no bot may receive a frame.
pub(super) fn check_zero_listener_delivery(
    observations: &HashMap<String, FrameDeliveryObservation>,
) -> Result<(), String> {
    if observations
        .values()
        .any(|observation| observation.attempted == 0 || observation.delivered != 0)
    {
        return Err("q4_zero_listener_delivery_mismatch".into());
    }
    Ok(())
}

/// The one-listener and busy cells: every attempted frame must be delivered.
pub(super) fn check_one_listener_delivery(
    observations: &HashMap<String, FrameDeliveryObservation>,
) -> Result<(), String> {
    if observations.values().any(|observation| {
        observation.attempted == 0 || observation.delivered != observation.attempted
    }) {
        return Err("q4_one_listener_delivery_mismatch".into());
    }
    Ok(())
}

impl Run {
    /// The removal cell: frames stop after removal while scripts keep running.
    pub(super) fn check_removal_end(
        &self,
        play: &Play,
        observations: &HashMap<String, FrameDeliveryObservation>,
    ) -> Result<(), String> {
        // The removal delay counts from each bot's script start, so an
        // early bot can remove its listener before observation. The
        // proof uses lifetime counts: frames delivered before removal,
        // none after, still attempted, still Running.
        if frame_delivery_removal_stable(&self.names) != Some(true)
            || observations
                .values()
                .any(|observation| observation.attempted <= observation.delivered)
            || !self.q4_scripts_are(play, script::RunState::Running)
        {
            return Err("q4_listener_removal_not_proven".into());
        }
        Ok(())
    }

    /// The pause cell: after resume, every listener delivers again.
    pub(super) fn check_pause_end(
        &self,
        play: &Play,
        observations: &HashMap<String, FrameDeliveryObservation>,
    ) -> Result<(), String> {
        let resumed = self
            .q4_resume_counts
            .as_ref()
            .ok_or("q4_pause_resume_not_proven")?;
        if !self.q4_scripts_are(play, script::RunState::Running)
            || observations
                .iter()
                .any(|(name, observation)| no_delivery_since(resumed, name, observation))
        {
            return Err("q4_listener_not_delivered_after_resume".into());
        }
        Ok(())
    }

    /// The stop cell: no listener delivers after the stop.
    pub(super) fn check_stop_end(
        &self,
        play: &Play,
        observations: &HashMap<String, FrameDeliveryObservation>,
    ) -> Result<(), String> {
        let stopped = self.q4_stop_counts.as_ref().ok_or("q4_stop_not_proven")?;
        if !self.q4_scripts_are(play, script::RunState::Idle)
            || observations
                .iter()
                .any(|(name, observation)| delivery_changed_since(stopped, name, observation))
        {
            return Err("q4_listener_delivered_after_stop".into());
        }
        Ok(())
    }
}
