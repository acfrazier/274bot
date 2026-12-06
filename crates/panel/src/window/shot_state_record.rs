//! [`ShotState`] capture-state queries and recording arming.

use std::mem;
use std::time::Instant;

use super::capture::{CaptureError, ShotCapture};
use super::shot_state::ShotState;

impl ShotState {
    pub fn capture_in_flight(&self) -> bool {
        !self.wanted.is_empty()
            || !self.done.is_empty()
            || self.active_capture.is_some()
            || self.actor_capture.is_some()
            || self.write_pending_label.is_some()
    }

    /// Arm a recording frame with the configured readback deadline.
    pub fn arm_record(&mut self) -> Result<(), CaptureError> {
        let deadline = self.capture_deadline(Instant::now())?;
        self.arm_record_with_deadline(deadline)
    }

    pub fn arm_record_with_deadline(&mut self, deadline: Instant) -> Result<(), CaptureError> {
        if deadline <= Instant::now() {
            return Err(CaptureError::Expired);
        }
        self.record_armed = true;
        self.record_deadline = Some(deadline);
        Ok(())
    }

    /// Take completed recording frames for the recorder pump.
    pub fn take_record(&mut self) -> Vec<ShotCapture> {
        mem::take(&mut self.record_done)
    }

    /// Drain asynchronous recorder refusals so the recorder can count each
    /// not-yet-accepted opportunity.
    pub fn take_record_drops(&mut self) -> u64 {
        mem::take(&mut self.record_drops)
    }

    /// True when the next render pass must stage a readback.
    pub fn capture_pending(&self) -> bool {
        !self.wanted.is_empty() || self.record_armed
    }
}
