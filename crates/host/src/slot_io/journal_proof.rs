use super::frame::FrameStamp;
use super::journal::{
    JournalConsumerRegistration, JournalPaintStamp, JournalProofFrame, JournalProofQueue,
    PendingJournalProof,
};
use crate::render::HeadIdentity;
use std::sync::atomic::Ordering;

struct GpuSlotPlan {
    readback_timeout: std::time::Duration,
    needs_registration: bool,
    stale_registration: Option<JournalConsumerRegistration>,
}

fn reserve_gpu_slot(
    queue: &parking_lot::Mutex<JournalProofQueue>,
    head: HeadIdentity,
) -> Option<GpuSlotPlan> {
    let mut queue = queue.lock();
    let policy = &queue.policy;
    let occupied = queue
        .frames
        .len()
        .saturating_add(if queue.pending.is_some() { 1 } else { 0 })
        .saturating_add(if queue.resolving_head.is_some() { 1 } else { 0 });
    if occupied >= policy.record_ceiling.get() {
        queue.last_error = Some(client_adapter::render::backend::ReadbackError::Limit);
        return None;
    }
    let timeout = policy.readback_timeout;
    if queue.pending.is_some() || queue.resolving_head.is_some() {
        queue.last_error = Some(client_adapter::render::backend::ReadbackError::Busy);
        return None;
    }
    let stale_registration = if queue
        .registration
        .as_ref()
        .is_some_and(|registration| registration.head != head)
    {
        queue.registration.take()
    } else {
        None
    };
    Some(GpuSlotPlan {
        readback_timeout: timeout,
        needs_registration: queue.registration.is_none(),
        stale_registration,
    })
}

fn begin_gpu_readback(
    handle: &client_adapter::render::backend::TextureHandle,
    consumer: client_adapter::render::backend::ConsumerFrame,
    timeout: std::time::Duration,
) -> Result<
    (
        client_adapter::render::backend::PendingReadback,
        client_adapter::render::backend::PresentToken,
        client_adapter::render::backend::CaptureGeometry,
    ),
    client_adapter::render::backend::ReadbackError,
> {
    let Some(token) = handle.present_token() else {
        return Err(client_adapter::render::backend::ReadbackError::Ungated);
    };
    if consumer.present_token() != token {
        return Err(client_adapter::render::backend::ReadbackError::StalePresent);
    }
    if !consumer.has_valid_scene() {
        return Err(client_adapter::render::backend::ReadbackError::InvalidScene);
    }
    let geometry =
        client_adapter::render::backend::CaptureGeometry::new(handle.width(), handle.height());
    let Some(deadline) = std::time::Instant::now().checked_add(timeout) else {
        return Err(client_adapter::render::backend::ReadbackError::Timeout);
    };
    let permit = client_adapter::render::backend::ReadbackBudget::process()
        .try_acquire(geometry, deadline)?;
    match consumer.try_begin_readback(
        client_adapter::render::backend::ReadbackKind::ValidScene,
        permit,
    ) {
        Ok(pending) => Ok((pending, token, geometry)),
        Err((error, consumer, permit)) => {
            drop(consumer);
            drop(permit);
            Err(error)
        }
    }
}

impl super::frame::FrameBuf {
    pub(super) fn publish_bounded_gpu_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        handle: client_adapter::render::backend::TextureHandle,
        stamp: Option<JournalPaintStamp>,
    ) -> bool {
        let Some(plan) = reserve_gpu_slot(queue, head) else {
            return false;
        };
        let GpuSlotPlan {
            readback_timeout,
            needs_registration,
            stale_registration,
        } = plan;
        drop(stale_registration);
        if !self.admit_gpu_head(queue, head, &handle, needs_registration) {
            return false;
        }
        let Some(consumer) = Self::take_gpu_consumer(queue, head) else {
            return false;
        };
        let (readback, token, geometry) =
            match begin_gpu_readback(&handle, consumer, readback_timeout) {
                Ok(parts) => parts,
                Err(error) => return Self::refuse_journal_proof(queue, error),
            };
        let pending = PendingJournalProof {
            readback,
            head,
            stamp,
            token,
            geometry,
        };
        self.commit_gpu_pending(queue, head, pending)
    }

    fn admit_gpu_head(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        handle: &client_adapter::render::backend::TextureHandle,
        needs_registration: bool,
    ) -> bool {
        if self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .head
            != Some(head)
        {
            Self::refuse_journal_proof(
                queue,
                client_adapter::render::backend::ReadbackError::Retired,
            );
            return false;
        }
        if needs_registration && !self.register_gpu_consumer(queue, head, handle) {
            return false;
        }
        true
    }

    fn register_gpu_consumer(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        handle: &client_adapter::render::backend::TextureHandle,
    ) -> bool {
        let registration = match handle.try_register_consumer() {
            Ok(registration) => registration,
            Err(error) => return Self::refuse_journal_proof(queue, error),
        };
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head != Some(head) {
            drop(inner);
            drop(registration);
            return Self::refuse_journal_proof(
                queue,
                client_adapter::render::backend::ReadbackError::Retired,
            );
        }
        let mut queue_state = queue.lock();
        if queue_state.registration.is_some() {
            queue_state.last_error = Some(client_adapter::render::backend::ReadbackError::Busy);
            drop(queue_state);
            drop(inner);
            drop(registration);
            return false;
        }
        queue_state.registration = Some(JournalConsumerRegistration { head, registration });
        drop(queue_state);
        drop(inner);
        true
    }

    fn take_gpu_consumer(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
    ) -> Option<client_adapter::render::backend::ConsumerFrame> {
        let queue_state = queue.lock();
        let Some(registration) = queue_state
            .registration
            .as_ref()
            .filter(|registration| registration.head == head)
        else {
            Self::refuse_journal_proof(
                queue,
                client_adapter::render::backend::ReadbackError::Retired,
            );
            return None;
        };
        match registration.registration.try_take_frame() {
            Ok(consumer) => consumer,
            Err(error) => {
                Self::refuse_journal_proof(queue, error);
                None
            }
        }
    }

    fn commit_gpu_pending(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        pending: PendingJournalProof,
    ) -> bool {
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head != Some(head) {
            drop(inner);
            drop(pending);
            return Self::refuse_journal_proof(
                queue,
                client_adapter::render::backend::ReadbackError::Retired,
            );
        }
        let mut queue_state = queue.lock();
        let policy = &queue_state.policy;
        let occupied = queue_state
            .frames
            .len()
            .saturating_add(if queue_state.pending.is_some() { 1 } else { 0 })
            .saturating_add(if queue_state.resolving_head.is_some() {
                1
            } else {
                0
            });
        if occupied >= policy.record_ceiling.get()
            || queue_state.pending.is_some()
            || queue_state.resolving_head.is_some()
        {
            queue_state.last_error = Some(client_adapter::render::backend::ReadbackError::Busy);
            drop(queue_state);
            drop(inner);
            drop(pending);
            return false;
        }
        queue_state.pending = Some(pending);
        queue_state.last_error = None;
        true
    }

    pub(super) fn complete_journal_readback(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        pending: PendingJournalProof,
        completed: client_adapter::render::backend::CompletedReadback,
    ) -> Result<(), client_adapter::render::backend::ReadbackError> {
        let (rgba, token, has_valid_scene, geometry, permit) = completed.into_parts();
        if let Err(error) = self.check_readback_parts(&pending, token, has_valid_scene, geometry) {
            drop(rgba);
            drop(permit);
            return Err(self.finish_journal_readback_error(queue, pending.head, error));
        }
        let (pixmap, permit) = match Self::journal_pixmap_from_rgba(rgba, geometry, permit) {
            Ok(converted) => converted,
            Err(error) => {
                return Err(self.finish_journal_readback_error(queue, pending.head, error));
            }
        };
        let proof = JournalProofFrame {
            generation: 0,
            pixmap,
            stamp: pending.stamp,
            gpu: true,
            frame_stamp: FrameStamp {
                head: pending.head,
                mailbox_sequence: 0,
                present_token: Some(token),
                has_valid_scene,
            },
            _readback_permit: Some(permit),
        };
        self.commit_readback_proof(queue, pending.head, proof)
    }

    fn check_readback_parts(
        &self,
        pending: &PendingJournalProof,
        token: client_adapter::render::backend::PresentToken,
        has_valid_scene: bool,
        geometry: client_adapter::render::backend::CaptureGeometry,
    ) -> Result<(), client_adapter::render::backend::ReadbackError> {
        if token != pending.token {
            return Err(client_adapter::render::backend::ReadbackError::StalePresent);
        }
        if !has_valid_scene {
            return Err(client_adapter::render::backend::ReadbackError::InvalidScene);
        }
        if geometry != pending.geometry {
            return Err(client_adapter::render::backend::ReadbackError::Limit);
        }
        if self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .head
            != Some(pending.head)
        {
            return Err(client_adapter::render::backend::ReadbackError::Retired);
        }
        Ok(())
    }

    fn commit_readback_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        pending_head: HeadIdentity,
        proof: JournalProofFrame,
    ) -> Result<(), client_adapter::render::backend::ReadbackError> {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        let mut queue_state = queue.lock();
        let error = Self::readback_commit_error(&inner, &queue_state, pending_head);
        if let Some(error) = error {
            Self::reset_readback_queue(&mut queue_state, error);
            drop(queue_state);
            drop(inner);
            drop(proof);
            return Err(error);
        }
        let Some(generation) = self.frame_generation.load(Ordering::Relaxed).checked_add(1) else {
            Self::reset_readback_queue(
                &mut queue_state,
                client_adapter::render::backend::ReadbackError::IdentityExhausted,
            );
            drop(queue_state);
            drop(inner);
            drop(proof);
            return Err(client_adapter::render::backend::ReadbackError::IdentityExhausted);
        };
        Self::store_readback_proof(&mut inner, &mut queue_state, generation, proof);
        self.frame_generation.store(generation, Ordering::Relaxed);
        Ok(())
    }

    fn readback_commit_error(
        inner: &super::frame::Mailbox,
        queue_state: &JournalProofQueue,
        pending_head: HeadIdentity,
    ) -> Option<client_adapter::render::backend::ReadbackError> {
        if inner.head != Some(pending_head) || queue_state.resolving_head != Some(pending_head) {
            return Some(client_adapter::render::backend::ReadbackError::Retired);
        }
        if queue_state.frames.len() >= queue_state.policy.record_ceiling.get()
            || queue_state.frames.capacity() < queue_state.policy.record_ceiling.get()
        {
            return Some(client_adapter::render::backend::ReadbackError::Limit);
        }
        None
    }

    fn reset_readback_queue(
        queue_state: &mut parking_lot::MutexGuard<'_, JournalProofQueue>,
        error: client_adapter::render::backend::ReadbackError,
    ) {
        queue_state.resolving_head = None;
        queue_state.last_error = Some(error);
    }

    fn store_readback_proof(
        inner: &mut super::frame::Mailbox,
        queue_state: &mut parking_lot::MutexGuard<'_, JournalProofQueue>,
        generation: u64,
        mut proof: JournalProofFrame,
    ) {
        proof.generation = generation;
        proof.frame_stamp.mailbox_sequence = generation;
        inner.render_fault = None;
        queue_state.frames.push_back(proof);
        queue_state.resolving_head = None;
        queue_state.last_error = None;
    }

    fn journal_pixmap_from_rgba(
        rgba: Vec<u8>,
        geometry: client_adapter::render::backend::CaptureGeometry,
        permit: client_adapter::render::backend::ReadbackPermit,
    ) -> Result<
        (
            client_adapter::graphics::PixMap,
            client_adapter::render::backend::ReadbackPermit,
        ),
        client_adapter::render::backend::ReadbackError,
    > {
        let pixels_len = Self::rgba_pixel_len(geometry)?;
        let raw_len = pixels_len
            .checked_mul(4)
            .ok_or(client_adapter::render::backend::ReadbackError::Limit)?;
        if rgba.len() != raw_len || permit.raw_bytes() != raw_len {
            return Err(client_adapter::render::backend::ReadbackError::Device);
        }
        let envelope = permit
            .stage_bytes()
            .checked_add(permit.raw_bytes())
            .ok_or(client_adapter::render::backend::ReadbackError::Limit)?;
        Self::check_rgba_budget(&rgba, pixels_len, envelope)?;
        let pixels = Self::convert_rgba_pixels(&rgba, pixels_len, envelope)?;
        drop(rgba);
        let width = i32::try_from(geometry.width())
            .map_err(|_| client_adapter::render::backend::ReadbackError::Limit)?;
        let height = i32::try_from(geometry.height())
            .map_err(|_| client_adapter::render::backend::ReadbackError::Limit)?;
        Ok((
            client_adapter::graphics::PixMap {
                width,
                height,
                pixels,
            },
            permit,
        ))
    }

    fn rgba_pixel_len(
        geometry: client_adapter::render::backend::CaptureGeometry,
    ) -> Result<usize, client_adapter::render::backend::ReadbackError> {
        let width = usize::try_from(geometry.width())
            .map_err(|_| client_adapter::render::backend::ReadbackError::Limit)?;
        let height = usize::try_from(geometry.height())
            .map_err(|_| client_adapter::render::backend::ReadbackError::Limit)?;
        let pixels_len = width
            .checked_mul(height)
            .ok_or(client_adapter::render::backend::ReadbackError::Limit)?;
        Ok(pixels_len)
    }

    fn check_rgba_budget(
        rgba: &Vec<u8>,
        pixels_len: usize,
        envelope: usize,
    ) -> Result<(), client_adapter::render::backend::ReadbackError> {
        let raw_and_pixels = rgba
            .capacity()
            .checked_add(
                pixels_len
                    .checked_mul(std::mem::size_of::<i32>())
                    .ok_or(client_adapter::render::backend::ReadbackError::Limit)?,
            )
            .ok_or(client_adapter::render::backend::ReadbackError::Limit)?;
        if raw_and_pixels > envelope {
            return Err(client_adapter::render::backend::ReadbackError::Limit);
        }
        Ok(())
    }

    fn convert_rgba_pixels(
        rgba: &Vec<u8>,
        pixels_len: usize,
        envelope: usize,
    ) -> Result<Vec<i32>, client_adapter::render::backend::ReadbackError> {
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(pixels_len)
            .map_err(|_| client_adapter::render::backend::ReadbackError::Limit)?;
        let converted_capacity = pixels
            .capacity()
            .checked_mul(std::mem::size_of::<i32>())
            .ok_or(client_adapter::render::backend::ReadbackError::Limit)?;
        if rgba
            .capacity()
            .checked_add(converted_capacity)
            .ok_or(client_adapter::render::backend::ReadbackError::Limit)?
            > envelope
        {
            return Err(client_adapter::render::backend::ReadbackError::Limit);
        }
        for rgba_pixel in rgba.as_chunks::<4>().0 {
            pixels.push(
                ((rgba_pixel[0] as i32) << 16)
                    | ((rgba_pixel[1] as i32) << 8)
                    | rgba_pixel[2] as i32,
            );
        }
        if pixels.len() != pixels_len {
            return Err(client_adapter::render::backend::ReadbackError::Device);
        }
        Ok(pixels)
    }
}
