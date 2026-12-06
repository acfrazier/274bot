//! [`ShotState`] readback reservation and completion: staging the next
//! readback under the process budget and finishing an active capture.

use std::time::Instant;

use crate::headed_record::RECORD_LABEL;
use client::render::backend::{CaptureGeometry, ReadbackBudget, ReadbackPermit};

use super::capture::{map_readback_error, ActiveCapture, CaptureError, ShotCapture, CAPTURE_QUEUE};
use super::shot_state::ShotState;
#[cfg(feature = "render-test-hooks")]
use super::test_hooks;

impl ShotState {
    pub(super) fn reserve_next_readback(
        &mut self,
        geometry: CaptureGeometry,
        now: Instant,
        paint_sequence: u64,
    ) -> Result<Option<ReadbackPermit>, CaptureError> {
        if self.active_capture.is_some() || (self.wanted.is_empty() && !self.record_armed) {
            return Ok(None);
        }
        let recording = self.wanted.is_empty() && self.record_armed;
        let kind = ReadbackKind {
            recording,
            actor_capture: !recording && self.actor_capture.is_some(),
        };
        let Some((permit, deadline)) = self.stage_readback_reservation(kind, geometry, now)? else {
            return Ok(None);
        };
        let (label, snapshot_json) = self.take_readback_label(kind.recording);
        self.active_capture = Some(ActiveCapture {
            label,
            snapshot_json,
            deadline,
            paint_sequence,
            recording: kind.recording,
            actor_capture: kind.actor_capture,
            stamp: None,
        });
        Ok(Some(permit))
    }

    fn stage_readback_reservation(
        &mut self,
        kind: ReadbackKind,
        geometry: CaptureGeometry,
        now: Instant,
    ) -> Result<Option<(ReadbackPermit, Instant)>, CaptureError> {
        if kind.actor_capture {
            if let Err(error) = self.validate_accepted_actor_for_staging() {
                self.discard_wanted_head(kind.actor_capture, error)?;
                return Err(error);
            }
        }
        let deadline = if kind.recording {
            self.record_deadline
        } else {
            self.wanted_deadlines.resize(self.wanted.len(), None);
            self.wanted_deadlines[0]
        };
        let deadline = self.next_readback_deadline(deadline, now, kind)?;
        if deadline <= now {
            self.fail_readback_reservation(kind, CaptureError::Expired)?;
            return Err(CaptureError::Expired);
        }
        if kind.recording && self.record_done.len() >= CAPTURE_QUEUE {
            self.discard_recording_slot();
            return Err(CaptureError::QueueFull);
        }
        if !kind.recording && screenshot_done_depth(self) >= CAPTURE_QUEUE {
            return Ok(None);
        }
        self.reserve_queue_slot(kind)?;
        let permit = self.acquire_readback_permit(kind, geometry, deadline)?;
        Ok(permit.map(|permit| (permit, deadline)))
    }

    fn reserve_queue_slot(&mut self, kind: ReadbackKind) -> Result<(), CaptureError> {
        let queue_reservation = if kind.recording {
            self.record_done.try_reserve_exact(1)
        } else {
            self.done.try_reserve_exact(1)
        };
        if queue_reservation.is_err() {
            self.fail_readback_reservation(kind, CaptureError::QueueFull)?;
            return Err(CaptureError::QueueFull);
        }
        Ok(())
    }

    fn acquire_readback_permit(
        &mut self,
        kind: ReadbackKind,
        geometry: CaptureGeometry,
        deadline: Instant,
    ) -> Result<Option<ReadbackPermit>, CaptureError> {
        match ReadbackBudget::process().try_acquire(geometry, deadline) {
            Ok(permit) => Ok(Some(permit)),
            Err(error) => {
                let error = map_readback_error(error);
                if kind.recording {
                    self.discard_recording_slot();
                    #[cfg(feature = "render-test-hooks")]
                    if error == CaptureError::Busy {
                        test_hooks::note_recording_busy();
                    }
                    return Err(error);
                }
                if error == CaptureError::Busy {
                    return Ok(None);
                }
                self.discard_wanted_head(kind.actor_capture, error)?;
                Err(error)
            }
        }
    }

    fn take_readback_label(&mut self, recording: bool) -> (Option<String>, String) {
        if recording {
            self.record_armed = false;
            self.record_deadline = None;
            (Some(RECORD_LABEL.to_string()), String::new())
        } else {
            let (label, snapshot) = self.wanted.remove(0);
            self.wanted_deadlines.remove(0);
            (Some(label), snapshot)
        }
    }

    fn next_readback_deadline(
        &mut self,
        deadline: Option<Instant>,
        now: Instant,
        kind: ReadbackKind,
    ) -> Result<Instant, CaptureError> {
        match deadline {
            Some(deadline) => Ok(deadline),
            None => match self.capture_deadline(now) {
                Ok(deadline) => Ok(deadline),
                Err(error) => {
                    self.fail_readback_reservation(kind, error)?;
                    Err(error)
                }
            },
        }
    }

    fn fail_readback_reservation(
        &mut self,
        kind: ReadbackKind,
        error: CaptureError,
    ) -> Result<(), CaptureError> {
        if kind.recording {
            self.discard_recording_slot();
            return Ok(());
        }
        self.discard_wanted_head(kind.actor_capture, error)
    }

    fn discard_recording_slot(&mut self) {
        self.record_armed = false;
        self.record_deadline = None;
        self.record_drops = self.record_drops.saturating_add(1);
    }

    fn discard_wanted_head(
        &mut self,
        actor_capture: bool,
        error: CaptureError,
    ) -> Result<(), CaptureError> {
        let (mut label, _) = self.wanted.remove(0);
        self.wanted_deadlines.remove(0);
        if actor_capture {
            self.actor_capture = None;
            self.reset_actor_display_confirmation();
        }
        self.record_capture_failure_owned(&mut label, error)
    }

    pub(super) fn attach_capture_stamp(
        &mut self,
        stamp: super::capture::CaptureStamp,
    ) -> Result<(), CaptureError> {
        let policy = self.capture_policy;
        let active = self
            .active_capture
            .as_ref()
            .ok_or(CaptureError::StaleHead)?;
        if active.stamp.is_some() {
            return Err(CaptureError::Busy);
        }
        let new_total = self
            .metadata_bytes()
            .checked_add(stamp.metadata_bytes())
            .ok_or(CaptureError::TooLarge)?;
        if new_total > policy.metadata_limit.get() {
            return Err(CaptureError::TooLarge);
        }
        self.active_capture
            .as_mut()
            .ok_or(CaptureError::StaleHead)?
            .stamp = Some(stamp);
        Ok(())
    }

    pub(super) fn refuse_capture_sequence(&mut self) {
        if !self.wanted.is_empty() {
            self.wanted_deadlines.resize(self.wanted.len(), None);
            let (mut label, _) = self.wanted.remove(0);
            self.wanted_deadlines.remove(0);
            if self.actor_capture.is_some() {
                self.actor_capture = None;
                self.reset_actor_display_confirmation();
            }
            let _ = self.record_capture_failure_owned(&mut label, CaptureError::SequenceExhausted);
        } else if self.record_armed {
            self.discard_recording_slot();
        }
    }

    pub(super) fn complete_active(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        permit: ReadbackPermit,
    ) -> Result<(), CaptureError> {
        let capture_stamp = self.validate_complete_active()?;
        let active = self.active_capture.take().ok_or(CaptureError::StaleHead)?;
        let actor_stamp = self.take_actor_stamp(active.actor_capture);
        let capture = ShotCapture {
            label: active.label.unwrap_or_default(),
            snapshot_json: active.snapshot_json,
            width,
            height,
            rgba,
            paint_sequence: capture_stamp.paint_sequence,
            actor_stamp,
            #[cfg(feature = "render-diagnostics")]
            pixel_roi: capture_stamp.pixel_roi,
            readback_permit: Some(permit),
        };
        self.push_completed_capture(capture, active.recording)
    }

    fn validate_complete_active(&mut self) -> Result<super::capture::CaptureStamp, CaptureError> {
        let active = self.active_capture_header()?;
        if active.paint_sequence != active.stamp.paint_sequence {
            return Err(CaptureError::StaleHead);
        }
        if active.deadline <= Instant::now() {
            return Err(CaptureError::Expired);
        }
        if active.actor_capture {
            self.validate_actor_fence()?;
        }
        if self.queue_full_for(active.recording) {
            return Err(CaptureError::QueueFull);
        }
        self.take_capture_stamp()
    }

    fn active_capture_header(&self) -> Result<ActiveCaptureHeader<'_>, CaptureError> {
        let active = self
            .active_capture
            .as_ref()
            .ok_or(CaptureError::StaleHead)?;
        let stamp = active.stamp.as_ref().ok_or(CaptureError::StaleHead)?;
        Ok(ActiveCaptureHeader {
            paint_sequence: active.paint_sequence,
            deadline: active.deadline,
            actor_capture: active.actor_capture,
            recording: active.recording,
            stamp,
        })
    }

    fn validate_actor_fence(&self) -> Result<(), CaptureError> {
        self.actor_capture
            .as_ref()
            .ok_or(CaptureError::StaleHead)
            .and_then(|accepted| accepted.fence.validate_after_staging())?;
        Ok(())
    }

    fn queue_full_for(&self, recording: bool) -> bool {
        if recording {
            self.record_done.len() >= CAPTURE_QUEUE
        } else {
            screenshot_done_depth(self) >= CAPTURE_QUEUE
        }
    }

    fn take_capture_stamp(&mut self) -> Result<super::capture::CaptureStamp, CaptureError> {
        self.active_capture
            .as_mut()
            .and_then(|active| active.stamp.take())
            .ok_or(CaptureError::StaleHead)
    }

    fn take_actor_stamp(
        &mut self,
        actor_capture: bool,
    ) -> Option<frontend_core::surface::FrameStamp> {
        if !actor_capture {
            return None;
        }
        let stamp = self
            .actor_capture
            .take()
            .map(|accepted| accepted.fence.stamp);
        self.reset_actor_display_confirmation();
        stamp
    }

    fn push_completed_capture(
        &mut self,
        capture: ShotCapture,
        recording: bool,
    ) -> Result<(), CaptureError> {
        if recording {
            self.record_done.push(capture);
        } else {
            self.done.push(capture);
        }
        Ok(())
    }

    pub(super) fn fail_active(&mut self, error: CaptureError) {
        let Some(active) = self.active_capture.take() else {
            return;
        };
        if active.actor_capture {
            self.actor_capture = None;
            self.reset_actor_display_confirmation();
        }
        if active.recording {
            self.record_drops = self.record_drops.saturating_add(1);
        } else if let Some(mut label) = active.label {
            if self.record_capture_failure_owned(&mut label, error).is_ok() {
                return;
            }
            self.mark_failed(&label, super::capture::capture_error_message(error));
        }
    }
}

/// Which ledger the next readback reservation serves.
#[derive(Copy, Clone)]
struct ReadbackKind {
    recording: bool,
    actor_capture: bool,
}

/// Borrowed view of the active capture's validation fields.
struct ActiveCaptureHeader<'a> {
    paint_sequence: u64,
    deadline: Instant,
    actor_capture: bool,
    recording: bool,
    stamp: &'a super::capture::CaptureStamp,
}

pub(super) fn screenshot_done_depth(shots: &ShotState) -> usize {
    shots
        .done
        .len()
        .saturating_add(usize::from(shots.write_pending_label.is_some()))
}
