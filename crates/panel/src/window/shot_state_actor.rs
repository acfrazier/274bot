//! [`ShotState`] methods for the accepted-actor capture path: frame
//! acceptance, display confirmation and actor failure.

use std::time::Instant;

use client_adapter::render::backend::ConsumerFrame;
use frontend_core::surface::FrameStamp;

use super::capture::{
    AcceptedActorCapture, ActorCaptureFence, CaptureError, ShotRequest, CAPTURE_NAME_BYTES,
    CAPTURE_QUEUE,
};
use super::shot_state::{reserve_snapshot, ShotState};

impl ShotState {
    /// Accept the selected actor's exact presented frame with a bounded
    /// snapshot builder. It receives the remaining byte allowance while the
    /// queued JSON and frame fence are still charged; returned capacity must
    /// fit within that allowance.
    pub fn accept_actor_frame(
        &mut self,
        actor: &str,
        build_snapshot: impl FnOnce(usize) -> Result<String, CaptureError>,
        fence: ActorCaptureFence,
    ) -> Result<(), CaptureError> {
        let policy = self.capture_policy;
        if actor.len() > CAPTURE_NAME_BYTES {
            return Err(CaptureError::TooLarge);
        }
        let index = self.actor_request_index(actor)?;
        if !self.actor_state_is_idle() {
            return Err(CaptureError::Busy);
        }
        fence.validate_before_staging()?;
        let request = &self.requests[index];
        let deadline = self.accepted_actor_deadline(request)?;
        if self.wanted.len() >= CAPTURE_QUEUE
            || self.wanted.try_reserve_exact(1).is_err()
            || self.wanted_deadlines.try_reserve_exact(1).is_err()
        {
            return Err(CaptureError::QueueFull);
        }
        let snapshot_allowance = self.fence_snapshot_allowance(policy, &fence)?;
        let snapshot_json = reserve_snapshot(snapshot_allowance, build_snapshot)?;
        self.verify_actor_total(policy, request, snapshot_json.capacity(), &fence)?;
        let request = self.requests.remove(index);
        let actor = request.actor.ok_or(CaptureError::MissingActorRequest)?;
        self.wanted.push((request.label, snapshot_json));
        self.wanted_deadlines.push(Some(deadline));
        self.actor_capture = Some(AcceptedActorCapture { actor, fence });
        self.actor_display_confirmed = false;
        self.actor_display_error = None;
        Ok(())
    }

    fn actor_request_index(&self, actor: &str) -> Result<usize, CaptureError> {
        self.requests
            .iter()
            .position(|request| request.actor.as_deref() == Some(actor))
            .ok_or(CaptureError::MissingActorRequest)
    }

    fn actor_state_is_idle(&self) -> bool {
        self.actor_capture.is_none()
            && self.wanted.is_empty()
            && self.active_capture.is_none()
            && self.done.is_empty()
            && self.write_pending_label.is_none()
            && self.record_done.is_empty()
    }

    fn fence_snapshot_allowance(
        &self,
        policy: super::capture::CapturePolicy,
        fence: &ActorCaptureFence,
    ) -> Result<usize, CaptureError> {
        let used_with_fence = self
            .metadata_bytes()
            .checked_add(fence.metadata_bytes())
            .ok_or(CaptureError::TooLarge)?;
        policy
            .metadata_limit
            .get()
            .checked_sub(used_with_fence)
            .ok_or(CaptureError::TooLarge)
    }

    fn verify_actor_total(
        &self,
        policy: super::capture::CapturePolicy,
        request: &ShotRequest,
        snapshot_capacity: usize,
        fence: &ActorCaptureFence,
    ) -> Result<(), CaptureError> {
        let new_total = self
            .metadata_bytes()
            .checked_sub(request.snapshot_json.capacity())
            .and_then(|bytes| bytes.checked_add(snapshot_capacity))
            .and_then(|bytes| bytes.checked_add(fence.metadata_bytes()))
            .ok_or(CaptureError::TooLarge)?;
        if new_total > policy.metadata_limit.get() {
            return Err(CaptureError::TooLarge);
        }
        Ok(())
    }

    fn accepted_actor_deadline(&self, request: &ShotRequest) -> Result<Instant, CaptureError> {
        let now = Instant::now();
        let deadline = match request.deadline {
            Some(deadline) => deadline,
            None => self.capture_deadline(now)?,
        };
        if deadline <= now {
            return Err(CaptureError::Expired);
        }
        Ok(deadline)
    }

    /// The consumer frame the UI must bind for this accepted actor shot.
    pub fn actor_consumer_frame(&self, actor: &str) -> Option<&ConsumerFrame> {
        self.actor_capture
            .as_ref()
            .filter(|accepted| accepted.actor == actor)
            .and_then(|accepted| accepted.fence.consumer_frame())
    }
    pub fn confirm_actor_display(
        &mut self,
        actor: &str,
        stamp: Option<FrameStamp>,
    ) -> Result<(), CaptureError> {
        self.actor_display_confirmed = false;
        self.actor_display_error = Some(CaptureError::StaleHead);
        let accepted = self
            .actor_capture
            .as_ref()
            .ok_or(CaptureError::MissingActorRequest)?;
        if accepted.actor != actor {
            return Err(CaptureError::StaleHead);
        }
        let stamp = stamp.ok_or(CaptureError::StaleHead)?;
        if !stamp.has_valid_scene() {
            self.actor_display_error = Some(CaptureError::InvalidScene);
            return Err(CaptureError::InvalidScene);
        }
        if stamp != accepted.fence.stamp {
            return Err(CaptureError::StaleHead);
        }
        self.actor_display_confirmed = true;
        self.actor_display_error = None;
        Ok(())
    }

    pub(super) fn reset_actor_display_confirmation(&mut self) {
        self.actor_display_confirmed = false;
        self.actor_display_error = None;
    }

    pub(super) fn validate_accepted_actor_for_staging(&self) -> Result<(), CaptureError> {
        if !self.actor_display_confirmed {
            return Err(self.actor_display_error.unwrap_or(CaptureError::StaleHead));
        }
        self.actor_capture
            .as_ref()
            .ok_or(CaptureError::StaleHead)?
            .fence
            .validate_before_staging()
    }

    pub(super) fn validate_active_actor_for_staging(&self) -> Result<(), CaptureError> {
        let active = self
            .active_capture
            .as_ref()
            .ok_or(CaptureError::StaleHead)?;
        if active.actor_capture {
            self.validate_accepted_actor_for_staging()
        } else {
            Ok(())
        }
    }

    pub(super) fn release_actor_consumer_after_staging(&mut self) -> Result<(), CaptureError> {
        let active = self
            .active_capture
            .as_ref()
            .ok_or(CaptureError::StaleHead)?;
        if active.actor_capture {
            self.actor_capture
                .as_mut()
                .ok_or(CaptureError::StaleHead)?
                .fence
                .release_consumer_after_staging();
        }
        Ok(())
    }

    pub fn holds_actor_frame(&self, actor: &str) -> bool {
        self.actor_capture
            .as_ref()
            .is_some_and(|accepted| accepted.actor == actor && !accepted.fence.staged)
    }

    /// Replace the sidecar on a still-queued actor job so the readback
    /// carries the current scene2 snapshot, not the JSON frozen at enqueue.
    pub fn refresh_actor_sidecar(
        &mut self,
        actor: &str,
        snapshot_json: String,
    ) -> Result<(), CaptureError> {
        let Some(index) = self
            .requests
            .iter()
            .position(|request| request.actor.as_deref() == Some(actor))
        else {
            return Ok(());
        };
        let old_bytes = self.requests[index].snapshot_json.capacity();
        let new_total = self
            .metadata_bytes()
            .saturating_sub(old_bytes)
            .checked_add(snapshot_json.capacity())
            .ok_or(CaptureError::TooLarge)?;
        if snapshot_json.capacity() > self.capture_policy.metadata_limit.get()
            || new_total > self.capture_policy.metadata_limit.get()
        {
            return Err(CaptureError::TooLarge);
        }
        self.requests[index].snapshot_json = snapshot_json;
        Ok(())
    }

    pub fn fail_actor_frame(
        &mut self,
        actor: &str,
        error: CaptureError,
    ) -> Result<(), CaptureError> {
        let index = self
            .requests
            .iter()
            .position(|request| request.actor.as_deref() == Some(actor))
            .ok_or(CaptureError::MissingActorRequest)?;
        let request = self.requests.remove(index);
        if let Err(error) = self.mark_failed_capture(&request.label, error) {
            self.requests.insert(index, request);
            return Err(error);
        }
        Ok(())
    }
}
