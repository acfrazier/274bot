//! [`ShotState`]: the whole-window capture coordination state, its capture
//! policy and the request admission path.

use std::num::NonZeroUsize;
use std::time::Instant;

use super::capture::{
    ActiveCapture, CaptureError, CapturePolicy, ShotCapture, ShotRequest, TerminalStatus,
    CAPTURE_NAME_BYTES, CAPTURE_QUEUE,
};

/// Whole-window capture coordination between the scenario sink (slot
/// thread), the UI body (per-frame drain), the render pass (readback),
/// and the panel frame (file write).
#[derive(Default)]
pub struct ShotState {
    pub(super) capture_policy: CapturePolicy,
    pub(super) wanted_deadlines: Vec<Option<Instant>>,
    pub(super) active_capture: Option<ActiveCapture>,
    pub(super) actor_capture: Option<super::capture::AcceptedActorCapture>,
    pub(super) actor_display_confirmed: bool,
    pub(super) actor_display_error: Option<CaptureError>,
    pub(super) record_deadline: Option<Instant>,
    /// Next recorder or benchmark UI poll, distinct from readback completion.
    pub(super) ui_work_deadline: Option<Instant>,
    /// Current UI animation demand used by [`super::config::RedrawMode::VSync`].
    pub(super) ui_pacing: super::pacing::UiPacing,
    pub(super) record_drops: u64,
    /// Requests pushed by the scenario sink / pair terminal path, drained
    /// by the UI body.
    pub requests: Vec<ShotRequest>,
    /// The UI body's per-frame drain: what the next render pass captures.
    pub wanted: Vec<(String, String)>,
    /// Captures completed by the render pass, consumed by the UI body.
    pub done: Vec<ShotCapture>,
    /// Most recent terminal outcomes.
    pub(super) terminal: Vec<TerminalStatus>,
    /// Active asynchronous write text, charged until a terminal outcome.
    pub(super) write_pending_label: Option<String>,
    pub(super) write_pending_bytes: usize,
    /// The panel retains its run directory after individual writes finish.
    pub(super) output_directory_bytes: usize,
    #[cfg(feature = "render-diagnostics")]
    pub(super) write_pending_diagnostic_charged: bool,
    /// Headed recording (`HEADED_RECORD=1`): set by the UI body when the
    /// frame pacer fires. The next render pass stages one extra readback
    /// from the same just-rendered texture; the capture lands in
    /// `record_done`, never in the PNG ledger.
    pub(super) record_armed: bool,
    /// Completed recording frames, consumed by the recorder pump.
    pub record_done: Vec<ShotCapture>,
}

impl ShotState {
    /// Set an explicit capture policy, typically to tighten the built-in
    /// defaults.
    pub fn configure_capture_policy(
        &mut self,
        metadata_limit: NonZeroUsize,
        readback_timeout: std::time::Duration,
    ) -> Result<(), CaptureError> {
        if readback_timeout.is_zero() {
            return Err(CaptureError::InvalidPolicy);
        }
        if !self.requests.is_empty()
            || !self.wanted.is_empty()
            || self.active_capture.is_some()
            || self.actor_capture.is_some()
            || !self.done.is_empty()
            || self.write_pending_label.is_some()
            || !self.record_done.is_empty()
            || !self.terminal.is_empty()
            || self.record_armed
            || self.record_deadline.is_some()
        {
            return Err(CaptureError::Busy);
        }
        self.capture_policy = CapturePolicy {
            metadata_limit,
            readback_timeout,
        };
        Ok(())
    }

    pub fn capture_deadline(&self, now: Instant) -> Result<Instant, CaptureError> {
        if self.capture_policy.readback_timeout.is_zero() {
            return Err(CaptureError::InvalidPolicy);
        }
        now.checked_add(self.capture_policy.readback_timeout)
            .ok_or(CaptureError::DeadlineOverflow)
    }

    /// Serialize an untagged request only inside its complete byte allowance.
    #[cfg(feature = "live-harness")]
    pub(crate) fn enqueue_bounded_snapshot(
        &mut self,
        label: &str,
        build: impl FnOnce(usize) -> Result<String, CaptureError>,
    ) -> Result<(), CaptureError> {
        self.enqueue_bounded_request(label, None, build)
    }

    /// Actor snapshots are rebuilt after a real stamped frame is accepted.
    /// Do not allocate a speculative JSON snapshot while waiting for that frame.
    #[cfg(feature = "live-harness")]
    pub(crate) fn enqueue_bounded_actor_request(
        &mut self,
        label: &str,
        actor: &str,
    ) -> Result<(), CaptureError> {
        self.enqueue_bounded_request(label, Some(actor), |_| Ok(String::new()))
    }

    #[cfg(feature = "live-harness")]
    fn enqueue_bounded_request(
        &mut self,
        label: &str,
        actor: Option<&str>,
        build: impl FnOnce(usize) -> Result<String, CaptureError>,
    ) -> Result<(), CaptureError> {
        let deadline = self.capture_deadline(Instant::now())?;
        if self.requests.len() >= CAPTURE_QUEUE {
            return Err(CaptureError::QueueFull);
        }
        if label.len() > CAPTURE_NAME_BYTES
            || actor.is_some_and(|actor| actor.len() > CAPTURE_NAME_BYTES)
        {
            return Err(CaptureError::TooLarge);
        }
        let remaining = metadata_room_left(self)?;
        let (label, remaining) = bounded_text_copy(label, remaining)?;
        let (actor, remaining) = match actor {
            Some(actor) => {
                let (owned, remaining) = bounded_text_copy(actor, remaining)?;
                (Some(owned), remaining)
            }
            None => (None, remaining),
        };
        let snapshot_json = build(remaining)?;
        if snapshot_json.capacity() > remaining {
            return Err(CaptureError::TooLarge);
        }
        self.enqueue_request(ShotRequest {
            label,
            snapshot_json,
            actor,
            deadline: Some(deadline),
        })
    }

    /// Replace the retained directory under the metadata lock. During the
    /// builder call the old and new paths overlap only within the configured
    /// metadata allowance.
    #[cfg(feature = "live-harness")]
    pub(crate) fn replace_output_directory(
        &mut self,
        directory: &mut Option<std::path::PathBuf>,
        build: impl FnOnce(usize) -> Result<std::path::PathBuf, CaptureError>,
    ) -> Result<(), CaptureError> {
        let maximum = metadata_room_left(self)?;
        let path = build(maximum)?;
        if path.capacity() > maximum {
            return Err(CaptureError::TooLarge);
        }
        let bytes = path.capacity();
        *directory = Some(path);
        self.output_directory_bytes = bytes;
        Ok(())
    }

    pub fn enqueue(&mut self, label: String, snapshot_json: String) -> Result<(), CaptureError> {
        self.enqueue_request(ShotRequest {
            label,
            snapshot_json,
            actor: None,
            deadline: None,
        })
    }

    pub fn enqueue_with_deadline(
        &mut self,
        label: String,
        snapshot_json: String,
        deadline: Instant,
    ) -> Result<(), CaptureError> {
        self.enqueue_request(ShotRequest {
            label,
            snapshot_json,
            actor: None,
            deadline: Some(deadline),
        })
    }

    pub fn enqueue_for_actor(
        &mut self,
        label: String,
        snapshot_json: String,
        actor: String,
    ) -> Result<(), CaptureError> {
        self.enqueue_request(ShotRequest {
            label,
            snapshot_json,
            actor: Some(actor),
            deadline: None,
        })
    }

    pub fn enqueue_for_actor_with_deadline(
        &mut self,
        label: String,
        snapshot_json: String,
        actor: String,
        deadline: Instant,
    ) -> Result<(), CaptureError> {
        self.enqueue_request(ShotRequest {
            label,
            snapshot_json,
            actor: Some(actor),
            deadline: Some(deadline),
        })
    }

    fn enqueue_request(&mut self, mut request: ShotRequest) -> Result<(), CaptureError> {
        let now = Instant::now();
        let deadline = match request.deadline {
            Some(deadline) => deadline,
            None => self.capture_deadline(now)?,
        };
        if deadline <= now {
            return Err(CaptureError::Expired);
        }
        request.deadline = Some(deadline);
        if self.requests.len() >= CAPTURE_QUEUE {
            return Err(CaptureError::QueueFull);
        }
        if request.label.len() > CAPTURE_NAME_BYTES
            || request
                .actor
                .as_ref()
                .is_some_and(|actor| actor.len() > CAPTURE_NAME_BYTES)
            || self
                .metadata_bytes()
                .checked_add(request.metadata_bytes())
                .is_none_or(|bytes| bytes > self.capture_policy.metadata_limit.get())
        {
            return Err(CaptureError::TooLarge);
        }
        self.requests
            .try_reserve_exact(1)
            .map_err(|_| CaptureError::QueueFull)?;
        self.terminal.retain(|status| status.label != request.label);
        self.requests.push(request);
        Ok(())
    }

    /// Promote untagged jobs. Actor-tagged jobs require an accepted stamped
    /// frame through [`Self::accept_actor_frame`].
    pub fn promote_requests(&mut self) -> usize {
        if self.actor_capture.is_some() {
            return 0;
        }
        let has_actor = self.requests.iter().any(|request| request.actor.is_some());
        let mut count = 0;
        let mut index = 0;
        while index < self.requests.len() {
            let promote = self.requests[index].actor.is_none() && !has_actor;
            if !promote || !self.wanted_slot_available() {
                index += 1;
                continue;
            }
            let request = self.requests.remove(index);
            self.wanted.push((request.label, request.snapshot_json));
            self.wanted_deadlines.push(request.deadline);
            count += 1;
        }
        count
    }

    /// First actor-tagged job still waiting for a presented frame.
    pub fn pending_actor_request(&self) -> Option<&ShotRequest> {
        self.requests.iter().find(|request| request.actor.is_some())
    }

    fn wanted_slot_available(&mut self) -> bool {
        self.wanted.len() < CAPTURE_QUEUE
            && self.wanted.try_reserve_exact(1).is_ok()
            && self.wanted_deadlines.try_reserve_exact(1).is_ok()
    }
}

#[cfg(feature = "live-harness")]
pub(super) fn metadata_room_left(shots: &ShotState) -> Result<usize, CaptureError> {
    shots
        .capture_policy
        .metadata_limit
        .get()
        .checked_sub(shots.metadata_bytes())
        .ok_or(CaptureError::TooLarge)
}

#[cfg(feature = "live-harness")]
pub(super) fn bounded_text_copy(
    text: &str,
    remaining: usize,
) -> Result<(String, usize), CaptureError> {
    let owned = super::capture::copy_text_with_capacity(text, remaining)?;
    let remaining = remaining
        .checked_sub(owned.capacity())
        .ok_or(CaptureError::TooLarge)?;
    Ok((owned, remaining))
}

pub(super) fn reserve_snapshot(
    allowance: usize,
    build: impl FnOnce(usize) -> Result<String, CaptureError>,
) -> Result<String, CaptureError> {
    let snapshot_json = build(allowance)?;
    if snapshot_json.capacity() > allowance {
        return Err(CaptureError::TooLarge);
    }
    Ok(snapshot_json)
}
