use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::frame::{FrameBuf, FramePaintStatus, FrameStamp};
use crate::render::HeadIdentity;
use client_adapter::render::backend::FrameOutput;

/// Policy state attached by the producer to the actual journal-fixture paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalPaintStamp {
    pub modal_root: i32,
    pub journal_paint_hidden: bool,
}

/// One immutable paint witness. A GPU proof keeps its process readback permit
/// until the consumer drops these pixels.
pub struct JournalProofFrame {
    pub generation: u64,
    pub pixmap: client_adapter::graphics::PixMap,
    pub stamp: Option<JournalPaintStamp>,
    pub gpu: bool,
    pub(super) frame_stamp: FrameStamp,
    pub(super) _readback_permit: Option<client_adapter::render::backend::ReadbackPermit>,
}

impl JournalProofFrame {
    pub fn frame_stamp(&self) -> &FrameStamp {
        &self.frame_stamp
    }
}

pub(super) struct JournalProofPolicy {
    pub(super) record_ceiling: NonZeroUsize,
    pub(super) readback_timeout: Duration,
}

impl Default for JournalProofPolicy {
    fn default() -> Self {
        Self {
            record_ceiling: FrameBuf::DEFAULT_JOURNAL_RECORD_CEILING,
            readback_timeout: FrameBuf::DEFAULT_JOURNAL_READBACK_TIMEOUT,
        }
    }
}

pub(super) struct JournalConsumerRegistration {
    pub(super) head: HeadIdentity,
    pub(super) registration: client_adapter::render::backend::ConsumerRegistration,
}

pub(super) struct PendingJournalProof {
    pub(super) readback: client_adapter::render::backend::PendingReadback,
    pub(super) head: HeadIdentity,
    pub(super) stamp: Option<JournalPaintStamp>,
    pub(super) token: client_adapter::render::backend::PresentToken,
    pub(super) geometry: client_adapter::render::backend::CaptureGeometry,
}

pub(super) struct JournalProofQueue {
    pub(super) frames: VecDeque<JournalProofFrame>,
    pub(super) policy: JournalProofPolicy,
    pub(super) registration: Option<JournalConsumerRegistration>,
    pub(super) pending: Option<PendingJournalProof>,
    pub(super) resolving_head: Option<HeadIdentity>,
    pub(super) last_error: Option<client_adapter::render::backend::ReadbackError>,
}

impl JournalProofQueue {
    fn new() -> Self {
        let policy = JournalProofPolicy::default();
        Self {
            frames: VecDeque::with_capacity(policy.record_ceiling.get()),
            policy,
            registration: None,
            pending: None,
            resolving_head: None,
            last_error: None,
        }
    }
}

fn journal_resource_matches(head: Option<HeadIdentity>, candidate: HeadIdentity) -> bool {
    match head {
        None => true,
        Some(expected) => expected == candidate,
    }
}

impl super::frame::FrameBuf {
    /// Maximum queued journal witnesses before publication refuses more work.
    pub const DEFAULT_JOURNAL_RECORD_CEILING: NonZeroUsize = NonZeroUsize::new(256).unwrap();

    /// Non-blocking journal readback deadline without an explicit override.
    pub const DEFAULT_JOURNAL_READBACK_TIMEOUT: Duration = Duration::from_secs(10);

    pub fn new_for_journal_proof() -> std::sync::Arc<Self> {
        let mut mailbox = Self::new();
        std::sync::Arc::get_mut(&mut mailbox)
            .expect("new fixture mailbox has one owner")
            .proof_frames = Some(parking_lot::Mutex::new(JournalProofQueue::new()));
        mailbox
    }

    /// Override journal capture limits while no proof or readback is owned.
    /// Existing queue storage is reused and grows only when needed.
    pub fn configure_journal_proof_policy(
        &self,
        record_ceiling: NonZeroUsize,
        readback_timeout: Duration,
    ) -> Result<(), client_adapter::render::backend::ReadbackError> {
        let queue = self
            .proof_frames
            .as_ref()
            .ok_or(client_adapter::render::backend::ReadbackError::Ungated)?;
        let mut queue = queue.lock();
        if !queue.frames.is_empty()
            || queue.registration.is_some()
            || queue.pending.is_some()
            || queue.resolving_head.is_some()
        {
            return Err(client_adapter::render::backend::ReadbackError::Limit);
        }
        queue
            .frames
            .try_reserve_exact(record_ceiling.get())
            .map_err(|_| client_adapter::render::backend::ReadbackError::Limit)?;
        queue.policy = JournalProofPolicy {
            record_ceiling,
            readback_timeout,
        };
        queue.last_error = None;
        Ok(())
    }

    /// Return the last typed bounded-capture refusal, if any.
    pub fn journal_proof_error(&self) -> Option<client_adapter::render::backend::ReadbackError> {
        self.proof_frames.as_ref()?.lock().last_error
    }

    pub fn take_journal_proof_result(
        &self,
    ) -> Result<Option<JournalProofFrame>, client_adapter::render::backend::ReadbackError> {
        let Some(queue) = &self.proof_frames else {
            return Ok(None);
        };
        let progress = self.poll_journal_readback(queue);
        let mut queue = queue.lock();
        if let Some(frame) = queue.frames.pop_front() {
            return Ok(Some(frame));
        }
        progress?;
        match queue.last_error.take() {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    pub(crate) fn publish_journal_paint(
        &self,
        head: HeadIdentity,
        frame: FrameOutput,
        stamp: JournalPaintStamp,
        status: FramePaintStatus,
    ) -> bool {
        if let Some(queue) = &self.proof_frames {
            self.publish_proof(queue, head, frame, Some(stamp), status)
        } else {
            self.publish_with_status(head, frame, status)
        }
    }

    /// Publish `head`'s paint into the proof queue, if `head` is attached.
    /// The identity check and the publication share one mailbox critical
    /// section, as in [`FrameBuf::publish_with_status`]: `retire_head`/`attach_head`
    /// take the same lock, so a head retired after its check cannot publish
    /// into its slot's reattached generation.
    pub(super) fn publish_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        frame: FrameOutput,
        stamp: Option<JournalPaintStamp>,
        status: FramePaintStatus,
    ) -> bool {
        if !frame.is_fresh() {
            self.update_render_fault(head, frame.render_fault());
            return false;
        }
        self.publish_bounded_proof(queue, head, frame, stamp, status)
    }

    fn update_render_fault(
        &self,
        head: HeadIdentity,
        fault: Option<client_adapter::render::backend::RenderFault>,
    ) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head == Some(head) {
            inner.render_fault = fault;
        }
    }

    fn publish_bounded_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        frame: FrameOutput,
        stamp: Option<JournalPaintStamp>,
        status: FramePaintStatus,
    ) -> bool {
        if let Err(error) = self.poll_journal_readback(queue) {
            Self::record_journal_error(queue, error);
        }
        {
            let mut inner = self
                .inner
                .lock()
                .expect("frame mailbox lock is never poisoned");
            if inner.head != Some(head) {
                drop(inner);
                return Self::refuse_journal_proof(
                    queue,
                    client_adapter::render::backend::ReadbackError::Retired,
                );
            }
            if matches!(&frame, FrameOutput::Texture(_)) {
                inner.render_fault = status.recovered_fault;
            }
        }
        match frame {
            FrameOutput::PixMap(pixmap) => {
                self.publish_bounded_cpu_proof(queue, head, pixmap, stamp, status)
            }
            FrameOutput::Texture(handle) => {
                self.publish_bounded_gpu_proof(queue, head, handle, stamp)
            }
            FrameOutput::Refused(fault) => {
                self.update_render_fault(head, Some(fault));
                false
            }
        }
    }

    fn publish_bounded_cpu_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        pixmap: client_adapter::graphics::PixMap,
        stamp: Option<JournalPaintStamp>,
        status: FramePaintStatus,
    ) -> bool {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head != Some(head) {
            drop(inner);
            return Self::refuse_journal_proof(
                queue,
                client_adapter::render::backend::ReadbackError::Retired,
            );
        }
        let mut queue = queue.lock();
        let policy = &queue.policy;
        let occupied = queue
            .frames
            .len()
            .saturating_add(if queue.pending.is_some() { 1 } else { 0 })
            .saturating_add(if queue.resolving_head.is_some() { 1 } else { 0 });
        if occupied >= policy.record_ceiling.get() {
            queue.last_error = Some(client_adapter::render::backend::ReadbackError::Limit);
            return false;
        }
        if queue.frames.capacity() < policy.record_ceiling.get() {
            queue.last_error = Some(client_adapter::render::backend::ReadbackError::Limit);
            return false;
        }
        let Some(generation) = self.frame_generation.load(Ordering::Relaxed).checked_add(1) else {
            queue.last_error =
                Some(client_adapter::render::backend::ReadbackError::IdentityExhausted);
            return false;
        };
        inner.render_fault = status.recovered_fault;
        queue.frames.push_back(JournalProofFrame {
            generation,
            pixmap,
            stamp,
            gpu: false,
            frame_stamp: FrameStamp {
                head,
                mailbox_sequence: generation,
                present_token: None,
                has_valid_scene: status.cpu_has_valid_scene,
            },
            _readback_permit: None,
        });
        queue.last_error = None;
        self.frame_generation.store(generation, Ordering::Relaxed);
        true
    }

    fn poll_journal_readback(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
    ) -> Result<(), client_adapter::render::backend::ReadbackError> {
        let mut pending = {
            let Some(mut queue) = queue.try_lock() else {
                return Err(client_adapter::render::backend::ReadbackError::Busy);
            };
            let Some(pending) = queue.pending.take() else {
                return Ok(());
            };
            queue.resolving_head = Some(pending.head);
            pending
        };
        match pending.readback.poll(std::time::Instant::now()) {
            Ok(None) => {
                let inner = self
                    .inner
                    .lock()
                    .expect("frame mailbox lock is never poisoned");
                let mut queue_state = queue.lock();
                if inner.head == Some(pending.head)
                    && queue_state.resolving_head == Some(pending.head)
                    && queue_state.pending.is_none()
                {
                    queue_state.pending = Some(pending);
                    queue_state.resolving_head = None;
                    Ok(())
                } else {
                    queue_state.resolving_head = None;
                    queue_state.last_error =
                        Some(client_adapter::render::backend::ReadbackError::Retired);
                    drop(queue_state);
                    drop(inner);
                    drop(pending);
                    Err(client_adapter::render::backend::ReadbackError::Retired)
                }
            }
            Ok(Some(completed)) => self.complete_journal_readback(queue, pending, completed),
            Err(error) => Err(self.finish_journal_readback_error(queue, pending.head, error)),
        }
    }

    pub(super) fn finish_journal_readback_error(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        error: client_adapter::render::backend::ReadbackError,
    ) -> client_adapter::render::backend::ReadbackError {
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        let mut queue_state = queue.lock();
        let error = if inner.head == Some(head) {
            error
        } else {
            client_adapter::render::backend::ReadbackError::Retired
        };
        if queue_state.resolving_head == Some(head) {
            queue_state.resolving_head = None;
        }
        queue_state.last_error = Some(error);
        error
    }

    fn record_journal_error(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        error: client_adapter::render::backend::ReadbackError,
    ) {
        queue.lock().last_error = Some(error);
    }

    pub(super) fn refuse_journal_proof(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        error: client_adapter::render::backend::ReadbackError,
    ) -> bool {
        Self::record_journal_error(queue, error);
        false
    }

    pub(super) fn cancel_journal_resources(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: Option<HeadIdentity>,
    ) {
        let (pending, registration) = {
            let mut queue = queue.lock();
            let pending = if queue
                .pending
                .as_ref()
                .is_some_and(|pending| journal_resource_matches(head, pending.head))
            {
                queue.pending.take()
            } else {
                None
            };
            let registration = if queue
                .registration
                .as_ref()
                .is_some_and(|registration| journal_resource_matches(head, registration.head))
            {
                queue.registration.take()
            } else {
                None
            };
            (pending, registration)
        };
        drop(pending);
        drop(registration);
    }
}
