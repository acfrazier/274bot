use std::collections::VecDeque;
use std::io::{Read, Write};
#[cfg(feature = "journal-paint-proof")]
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::Weak;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::native_input::{NativeInputAuthority, NativeInputPermit};

#[cfg(unix)]
use std::os::unix::io::{AsRawFd, RawFd};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::os::unix::net::UnixStream as WakeStream;

#[cfg(windows)]
use std::net::TcpStream;
#[cfg(windows)]
use std::net::TcpStream as WakeStream;
#[cfg(windows)]
use std::os::windows::io::{AsRawSocket, RawSocket};

use client::client::{present::pack_rgb, GameShell, APPLET_H, APPLET_W};
use client::render::backend::FrameOutput;

use crate::lock_order::Mutex as FrameMutex;
use crate::render::{HeadIdentity, RenderRefusal};

/// OS socket handle used by the idle park (`poll` / `WSAPoll`).
#[cfg(unix)]
pub(crate) use std::os::unix::io::RawFd as WaitHandle;
#[cfg(windows)]
pub(crate) use std::os::windows::io::RawSocket as WaitHandle;

/// Maximum handles one wait/park may observe (control + client socket).
/// Fixed so wait/park stay stack-only — no heap per idle park.
pub(crate) const MAX_WAIT_HANDLES: usize = 2;

/// Wait until any of `handles` is readable (data, hangup, or error), or
/// `timeout` elapses. Only the first `handles.len()` entries of the returned
/// stack array are meaningful. Empty `handles` is a pure sleep (all false).
///
/// Stack-only: fixed `[pollfd|WSAPOLLFD; MAX_WAIT_HANDLES]` + `[bool; N]`.
/// Unix: `poll(2)`. Windows: `WSAPoll` on pointer-width `SOCKET` values —
/// never truncates to 32-bit fds and never busy-spins.
pub(crate) fn wait_readable(handles: &[WaitHandle], timeout: Duration) -> [bool; MAX_WAIT_HANDLES] {
    debug_assert!(
        handles.len() <= MAX_WAIT_HANDLES,
        "wait_readable supports at most {MAX_WAIT_HANDLES} handles"
    );
    let n = handles.len().min(MAX_WAIT_HANDLES);
    let mut out = [false; MAX_WAIT_HANDLES];
    if n == 0 {
        std::thread::sleep(timeout);
        return out;
    }
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);

    #[cfg(unix)]
    {
        let mut fds = [libc::pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        }; MAX_WAIT_HANDLES];
        for i in 0..n {
            fds[i] = libc::pollfd {
                fd: handles[i],
                events: libc::POLLIN,
                revents: 0,
            };
        }
        // SAFETY: `fds` is a live stack array whose first `n` entries are
        // initialized `pollfd`s (`n <= MAX_WAIT_HANDLES`); `poll` only writes
        // `revents` within that range.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), n as libc::nfds_t, ms) };
        if rc > 0 {
            let mask = libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
            for i in 0..n {
                out[i] = fds[i].revents & mask != 0;
            }
        }
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Networking::WinSock::{
            WSAPoll, POLLERR, POLLHUP, POLLIN, POLLNVAL, SOCKET, WSAPOLLFD,
        };
        let mut fds = [WSAPOLLFD {
            fd: SOCKET::MAX, // unused slots ignored; WSAPoll sees only `n`
            events: 0,
            revents: 0,
        }; MAX_WAIT_HANDLES];
        for i in 0..n {
            fds[i] = WSAPOLLFD {
                fd: handles[i] as SOCKET,
                events: POLLIN,
                revents: 0,
            };
        }
        // SAFETY: `fds` is a live stack array whose first `n` entries are
        // initialized `WSAPOLLFD`s (`n <= MAX_WAIT_HANDLES`); `WSAPoll` only
        // writes `revents` within that range.
        let rc = unsafe { WSAPoll(fds.as_mut_ptr(), n as u32, ms) };
        if rc > 0 {
            let mask = POLLIN | POLLHUP | POLLERR | POLLNVAL;
            for i in 0..n {
                out[i] = fds[i].revents & mask != 0;
            }
        }
    }

    out
}

/// Policy state attached by the producer to the actual journal-fixture paint.
#[cfg(feature = "journal-paint-proof")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalPaintStamp {
    pub modal_root: i32,
    pub journal_paint_hidden: bool,
}

/// One immutable paint witness. A GPU proof keeps its process readback permit
/// until the consumer drops these pixels.
#[cfg(feature = "journal-paint-proof")]
pub struct JournalProofFrame {
    pub generation: u64,
    pub pixmap: client::graphics::PixMap,
    pub stamp: Option<JournalPaintStamp>,
    pub gpu: bool,
    frame_stamp: FrameStamp,
    _readback_permit: Option<client::render::backend::ReadbackPermit>,
}

#[cfg(feature = "journal-paint-proof")]
impl JournalProofFrame {
    pub fn frame_stamp(&self) -> &FrameStamp {
        &self.frame_stamp
    }
}

#[cfg(feature = "journal-paint-proof")]
struct JournalProofPolicy {
    record_ceiling: NonZeroUsize,
    readback_timeout: Duration,
}

#[cfg(feature = "journal-paint-proof")]
impl Default for JournalProofPolicy {
    fn default() -> Self {
        Self {
            record_ceiling: FrameBuf::DEFAULT_JOURNAL_RECORD_CEILING,
            readback_timeout: FrameBuf::DEFAULT_JOURNAL_READBACK_TIMEOUT,
        }
    }
}

#[cfg(feature = "journal-paint-proof")]
struct JournalConsumerRegistration {
    head: HeadIdentity,
    registration: client::render::backend::ConsumerRegistration,
}

#[cfg(feature = "journal-paint-proof")]
struct PendingJournalProof {
    readback: client::render::backend::PendingReadback,
    head: HeadIdentity,
    stamp: Option<JournalPaintStamp>,
    token: client::render::backend::PresentToken,
    geometry: client::render::backend::CaptureGeometry,
}

#[cfg(feature = "journal-paint-proof")]
struct JournalProofQueue {
    frames: VecDeque<JournalProofFrame>,
    policy: JournalProofPolicy,
    registration: Option<JournalConsumerRegistration>,
    pending: Option<PendingJournalProof>,
    resolving_head: Option<HeadIdentity>,
    last_error: Option<client::render::backend::ReadbackError>,
}

#[cfg(feature = "journal-paint-proof")]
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

/// Per-slot frame mailbox: the slot's attached render head publishes each
/// rendered [`FrameOutput`] here; the panel hands it to the frame consumer
/// with [`FrameBuf::take`] (one consumer per mailbox — a
/// `FrameOutput::Texture` hands its wgpu view off once, no Clone).
/// [`FrameBuf::snapshot`] stays for the CPU packing path and the tests.
/// Replaces the old packed-pixels byte buffer.
///
/// Publication is identity-checked: the mailbox accepts frames only from
/// the head attached to it (`(SlotKey, head_generation)`), so a retired
/// head can never publish into a reattached head's mailbox.
pub struct FrameBuf {
    inner: FrameMutex<Mailbox>,
    frame_generation: AtomicU64,
    #[cfg(feature = "journal-paint-proof")]
    proof_frames: Option<parking_lot::Mutex<JournalProofQueue>>,
}

/// Identity and scene authority frozen with one accepted mailbox frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameStamp {
    head: HeadIdentity,
    mailbox_sequence: u64,
    present_token: Option<client::render::backend::PresentToken>,
    has_valid_scene: bool,
}

impl FrameStamp {
    pub const fn head(&self) -> HeadIdentity {
        self.head
    }

    pub const fn mailbox_sequence(&self) -> u64 {
        self.mailbox_sequence
    }

    pub const fn present_token(&self) -> Option<client::render::backend::PresentToken> {
        self.present_token
    }

    pub const fn has_valid_scene(&self) -> bool {
        self.has_valid_scene
    }
}

/// Single-consumer output, authority and diagnostics move as one envelope.
pub struct PresentedFrame {
    output: FrameOutput,
    stamp: FrameStamp,
    #[cfg(feature = "render-diagnostics")]
    roi: Option<client::render::diagnostics::PixelRoiMeta>,
}

impl PresentedFrame {
    pub fn stamp(&self) -> &FrameStamp {
        &self.stamp
    }

    pub fn output(&self) -> &FrameOutput {
        &self.output
    }

    pub fn into_output(self) -> FrameOutput {
        self.output
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn roi(&self) -> Option<&client::render::diagnostics::PixelRoiMeta> {
        self.roi.as_ref()
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn take_roi(&mut self) -> Option<client::render::diagnostics::PixelRoiMeta> {
        self.roi.take()
    }
}

/// One lock owns the latest frame, the head allowed to publish it and,
/// under `render-diagnostics`, the sidecar that belongs to it. Publish and
/// take share this critical section so a later publish cannot attach a new
/// ROI to an earlier take.
struct Mailbox {
    frame: Option<PresentedFrame>,
    /// The attached head whose frames this mailbox accepts: set when the
    /// head attaches, cleared when it retires.
    head: Option<HeadIdentity>,
    /// Why the slot's draw request has no head, while its attach is refused.
    refused: Option<RenderRefusal>,
    render_fault: Option<client::render::backend::RenderFault>,
    #[cfg(feature = "draw-memory-profile")]
    next_render_bytes_request: Option<u64>,
    #[cfg(feature = "draw-memory-profile")]
    render_bytes_request: Option<u64>,
    #[cfg(feature = "draw-memory-profile")]
    render_bytes_sample: Option<client::render::budget::RenderBytes>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    fair_stats: Option<crate::render_head::HeadFairStats>,
}

#[cfg(any(test, feature = "render-test-hooks"))]
fn arc_fixed_storage_bytes<T>() -> usize {
    let header = std::alloc::Layout::new::<(
        std::sync::atomic::AtomicUsize,
        std::sync::atomic::AtomicUsize,
    )>();
    header
        .extend(std::alloc::Layout::new::<T>())
        .expect("the fixed mailbox Arc layout fits usize")
        .0
        .pad_to_align()
        .size()
}

/// By-value paint metadata; no payload allocation or framebuffer layout change.
#[derive(Clone, Copy, Default)]
pub(crate) struct FramePaintStatus {
    cpu_has_valid_scene: bool,
    recovered_fault: Option<client::render::backend::RenderFault>,
}

impl FramePaintStatus {
    pub(crate) const fn new(
        cpu_has_valid_scene: bool,
        recovered_fault: Option<client::render::backend::RenderFault>,
    ) -> Self {
        Self {
            cpu_has_valid_scene,
            recovered_fault,
        }
    }
}

impl FrameBuf {
    /// Maximum queued journal witnesses before publication refuses more work.
    #[cfg(feature = "journal-paint-proof")]
    pub const DEFAULT_JOURNAL_RECORD_CEILING: NonZeroUsize = NonZeroUsize::new(256).unwrap();

    /// Non-blocking journal readback deadline without an explicit override.
    #[cfg(feature = "journal-paint-proof")]
    pub const DEFAULT_JOURNAL_READBACK_TIMEOUT: Duration = Duration::from_secs(10);

    /// Exact fixed Arc allocation for this feature configuration. Hook builds
    /// include instrumentation. The no-hook test measures production separately.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub fn fixed_storage_bytes() -> usize {
        arc_fixed_storage_bytes::<Self>()
    }

    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            inner: FrameMutex::new(Mailbox {
                frame: None,
                head: None,
                refused: None,
                render_fault: None,
                #[cfg(feature = "draw-memory-profile")]
                next_render_bytes_request: Some(1),
                #[cfg(feature = "draw-memory-profile")]
                render_bytes_request: None,
                #[cfg(feature = "draw-memory-profile")]
                render_bytes_sample: None,
                #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
                fair_stats: None,
            }),
            frame_generation: AtomicU64::new(0),
            #[cfg(feature = "journal-paint-proof")]
            proof_frames: None,
        })
    }
    /// Create a bounded fixture mailbox that retains every accepted journal paint.
    #[cfg(feature = "journal-paint-proof")]
    pub fn new_for_journal_proof() -> std::sync::Arc<Self> {
        let mut mailbox = Self::new();
        std::sync::Arc::get_mut(&mut mailbox)
            .expect("new fixture mailbox has one owner")
            .proof_frames = Some(parking_lot::Mutex::new(JournalProofQueue::new()));
        mailbox
    }

    /// Override journal capture limits while no proof or readback is owned.
    /// Existing queue storage is reused and grows only when needed.
    #[cfg(feature = "journal-paint-proof")]
    pub fn configure_journal_proof_policy(
        &self,
        record_ceiling: NonZeroUsize,
        readback_timeout: Duration,
    ) -> Result<(), client::render::backend::ReadbackError> {
        let queue = self
            .proof_frames
            .as_ref()
            .ok_or(client::render::backend::ReadbackError::Ungated)?;
        let mut queue = queue.lock();
        if !queue.frames.is_empty()
            || queue.registration.is_some()
            || queue.pending.is_some()
            || queue.resolving_head.is_some()
        {
            return Err(client::render::backend::ReadbackError::Limit);
        }
        queue
            .frames
            .try_reserve_exact(record_ceiling.get())
            .map_err(|_| client::render::backend::ReadbackError::Limit)?;
        queue.policy = JournalProofPolicy {
            record_ceiling,
            readback_timeout,
        };
        queue.last_error = None;
        Ok(())
    }

    /// Return the last typed bounded-capture refusal, if any.
    #[cfg(feature = "journal-paint-proof")]
    pub fn journal_proof_error(&self) -> Option<client::render::backend::ReadbackError> {
        self.proof_frames.as_ref()?.lock().last_error
    }

    #[cfg(feature = "journal-paint-proof")]
    pub fn take_journal_proof_result(
        &self,
    ) -> Result<Option<JournalProofFrame>, client::render::backend::ReadbackError> {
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

    #[cfg(feature = "journal-paint-proof")]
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
    #[cfg(feature = "journal-paint-proof")]
    fn publish_proof(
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

    #[cfg(feature = "journal-paint-proof")]
    fn update_render_fault(
        &self,
        head: HeadIdentity,
        fault: Option<client::render::backend::RenderFault>,
    ) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head == Some(head) {
            inner.render_fault = fault;
        }
    }

    #[cfg(feature = "journal-paint-proof")]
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
                    client::render::backend::ReadbackError::Retired,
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

    #[cfg(feature = "journal-paint-proof")]
    fn publish_bounded_cpu_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        pixmap: client::graphics::PixMap,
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
                client::render::backend::ReadbackError::Retired,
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
            queue.last_error = Some(client::render::backend::ReadbackError::Limit);
            return false;
        }
        if queue.frames.capacity() < policy.record_ceiling.get() {
            queue.last_error = Some(client::render::backend::ReadbackError::Limit);
            return false;
        }
        let Some(generation) = self.frame_generation.load(Ordering::Relaxed).checked_add(1) else {
            queue.last_error = Some(client::render::backend::ReadbackError::IdentityExhausted);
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

    #[cfg(feature = "journal-paint-proof")]
    fn publish_bounded_gpu_proof(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        handle: client::render::backend::TextureHandle,
        stamp: Option<JournalPaintStamp>,
    ) -> bool {
        let (timeout, needs_registration, old_registration) = {
            let mut queue = queue.lock();
            let policy = &queue.policy;
            let occupied = queue
                .frames
                .len()
                .saturating_add(if queue.pending.is_some() { 1 } else { 0 })
                .saturating_add(if queue.resolving_head.is_some() { 1 } else { 0 });
            if occupied >= policy.record_ceiling.get() {
                queue.last_error = Some(client::render::backend::ReadbackError::Limit);
                return false;
            }
            let timeout = policy.readback_timeout;
            if queue.pending.is_some() || queue.resolving_head.is_some() {
                queue.last_error = Some(client::render::backend::ReadbackError::Busy);
                return false;
            }
            let old_registration = if queue
                .registration
                .as_ref()
                .is_some_and(|registration| registration.head != head)
            {
                queue.registration.take()
            } else {
                None
            };
            (timeout, queue.registration.is_none(), old_registration)
        };
        drop(old_registration);

        if self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .head
            != Some(head)
        {
            return Self::refuse_journal_proof(
                queue,
                client::render::backend::ReadbackError::Retired,
            );
        }

        if needs_registration {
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
                    client::render::backend::ReadbackError::Retired,
                );
            }
            let mut queue_state = queue.lock();
            if queue_state.registration.is_some() {
                queue_state.last_error = Some(client::render::backend::ReadbackError::Busy);
                drop(queue_state);
                drop(inner);
                drop(registration);
                return false;
            }
            queue_state.registration = Some(JournalConsumerRegistration { head, registration });
            drop(queue_state);
            drop(inner);
        }

        let consumer = {
            let queue_state = queue.lock();
            let Some(registration) = queue_state
                .registration
                .as_ref()
                .filter(|registration| registration.head == head)
            else {
                return Self::refuse_journal_proof(
                    queue,
                    client::render::backend::ReadbackError::Retired,
                );
            };
            match registration.registration.try_take_frame() {
                Ok(consumer) => consumer,
                Err(error) => return Self::refuse_journal_proof(queue, error),
            }
        };
        let Some(consumer) = consumer else {
            return false;
        };
        let Some(token) = handle.present_token() else {
            drop(consumer);
            return Self::refuse_journal_proof(
                queue,
                client::render::backend::ReadbackError::Ungated,
            );
        };
        if consumer.present_token() != token {
            drop(consumer);
            return Self::refuse_journal_proof(
                queue,
                client::render::backend::ReadbackError::StalePresent,
            );
        }
        if !consumer.has_valid_scene() {
            drop(consumer);
            return Self::refuse_journal_proof(
                queue,
                client::render::backend::ReadbackError::InvalidScene,
            );
        }
        let geometry =
            client::render::backend::CaptureGeometry::new(handle.width(), handle.height());
        let Some(deadline) = std::time::Instant::now().checked_add(timeout) else {
            drop(consumer);
            return Self::refuse_journal_proof(
                queue,
                client::render::backend::ReadbackError::Timeout,
            );
        };
        let permit = match client::render::backend::ReadbackBudget::process()
            .try_acquire(geometry, deadline)
        {
            Ok(permit) => permit,
            Err(error) => {
                drop(consumer);
                return Self::refuse_journal_proof(queue, error);
            }
        };
        let pending = match consumer
            .try_begin_readback(client::render::backend::ReadbackKind::ValidScene, permit)
        {
            Ok(pending) => pending,
            Err((error, consumer, permit)) => {
                drop(consumer);
                drop(permit);
                return Self::refuse_journal_proof(queue, error);
            }
        };
        let pending = PendingJournalProof {
            readback: pending,
            head,
            stamp,
            token,
            geometry,
        };
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head != Some(head) {
            drop(inner);
            drop(pending);
            return Self::refuse_journal_proof(
                queue,
                client::render::backend::ReadbackError::Retired,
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
            queue_state.last_error = Some(client::render::backend::ReadbackError::Busy);
            drop(queue_state);
            drop(inner);
            drop(pending);
            return false;
        }
        queue_state.pending = Some(pending);
        queue_state.last_error = None;
        true
    }

    #[cfg(feature = "journal-paint-proof")]
    fn poll_journal_readback(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
    ) -> Result<(), client::render::backend::ReadbackError> {
        let mut pending = {
            let Some(mut queue) = queue.try_lock() else {
                return Err(client::render::backend::ReadbackError::Busy);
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
                    queue_state.last_error = Some(client::render::backend::ReadbackError::Retired);
                    drop(queue_state);
                    drop(inner);
                    drop(pending);
                    Err(client::render::backend::ReadbackError::Retired)
                }
            }
            Ok(Some(completed)) => self.complete_journal_readback(queue, pending, completed),
            Err(error) => Err(self.finish_journal_readback_error(queue, pending.head, error)),
        }
    }

    #[cfg(feature = "journal-paint-proof")]
    fn complete_journal_readback(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        pending: PendingJournalProof,
        completed: client::render::backend::CompletedReadback,
    ) -> Result<(), client::render::backend::ReadbackError> {
        let (rgba, token, has_valid_scene, geometry, permit) = completed.into_parts();
        if token != pending.token {
            drop(rgba);
            drop(permit);
            return Err(self.finish_journal_readback_error(
                queue,
                pending.head,
                client::render::backend::ReadbackError::StalePresent,
            ));
        }
        if !has_valid_scene {
            drop(rgba);
            drop(permit);
            return Err(self.finish_journal_readback_error(
                queue,
                pending.head,
                client::render::backend::ReadbackError::InvalidScene,
            ));
        }
        if geometry != pending.geometry {
            drop(rgba);
            drop(permit);
            return Err(self.finish_journal_readback_error(
                queue,
                pending.head,
                client::render::backend::ReadbackError::Limit,
            ));
        }
        if self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .head
            != Some(pending.head)
        {
            drop(rgba);
            drop(permit);
            return Err(self.finish_journal_readback_error(
                queue,
                pending.head,
                client::render::backend::ReadbackError::Retired,
            ));
        }
        let (pixmap, permit) = match Self::journal_pixmap_from_rgba(rgba, geometry, permit) {
            Ok(converted) => converted,
            Err(error) => {
                return Err(self.finish_journal_readback_error(queue, pending.head, error));
            }
        };
        let mut proof = JournalProofFrame {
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
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        let mut queue_state = queue.lock();
        let error = if inner.head != Some(pending.head)
            || queue_state.resolving_head != Some(pending.head)
        {
            Some(client::render::backend::ReadbackError::Retired)
        } else if queue_state.frames.len() >= queue_state.policy.record_ceiling.get()
            || queue_state.frames.capacity() < queue_state.policy.record_ceiling.get()
        {
            Some(client::render::backend::ReadbackError::Limit)
        } else {
            None
        };
        if let Some(error) = error {
            queue_state.resolving_head = None;
            queue_state.last_error = Some(error);
            drop(queue_state);
            drop(inner);
            drop(proof);
            return Err(error);
        }
        let Some(generation) = self.frame_generation.load(Ordering::Relaxed).checked_add(1) else {
            queue_state.resolving_head = None;
            queue_state.last_error =
                Some(client::render::backend::ReadbackError::IdentityExhausted);
            drop(queue_state);
            drop(inner);
            drop(proof);
            return Err(client::render::backend::ReadbackError::IdentityExhausted);
        };
        proof.generation = generation;
        proof.frame_stamp.mailbox_sequence = generation;
        inner.render_fault = None;
        queue_state.frames.push_back(proof);
        queue_state.resolving_head = None;
        queue_state.last_error = None;
        self.frame_generation.store(generation, Ordering::Relaxed);
        Ok(())
    }

    #[cfg(feature = "journal-paint-proof")]
    fn journal_pixmap_from_rgba(
        rgba: Vec<u8>,
        geometry: client::render::backend::CaptureGeometry,
        permit: client::render::backend::ReadbackPermit,
    ) -> Result<
        (
            client::graphics::PixMap,
            client::render::backend::ReadbackPermit,
        ),
        client::render::backend::ReadbackError,
    > {
        let width = usize::try_from(geometry.width())
            .map_err(|_| client::render::backend::ReadbackError::Limit)?;
        let height = usize::try_from(geometry.height())
            .map_err(|_| client::render::backend::ReadbackError::Limit)?;
        let pixels_len = width
            .checked_mul(height)
            .ok_or(client::render::backend::ReadbackError::Limit)?;
        let raw_len = pixels_len
            .checked_mul(4)
            .ok_or(client::render::backend::ReadbackError::Limit)?;
        if rgba.len() != raw_len || permit.raw_bytes() != raw_len {
            return Err(client::render::backend::ReadbackError::Device);
        }
        let envelope = permit
            .stage_bytes()
            .checked_add(permit.raw_bytes())
            .ok_or(client::render::backend::ReadbackError::Limit)?;
        let raw_and_pixels = rgba
            .capacity()
            .checked_add(
                pixels_len
                    .checked_mul(std::mem::size_of::<i32>())
                    .ok_or(client::render::backend::ReadbackError::Limit)?,
            )
            .ok_or(client::render::backend::ReadbackError::Limit)?;
        if raw_and_pixels > envelope {
            return Err(client::render::backend::ReadbackError::Limit);
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(pixels_len)
            .map_err(|_| client::render::backend::ReadbackError::Limit)?;
        let converted_capacity = pixels
            .capacity()
            .checked_mul(std::mem::size_of::<i32>())
            .ok_or(client::render::backend::ReadbackError::Limit)?;
        if rgba
            .capacity()
            .checked_add(converted_capacity)
            .ok_or(client::render::backend::ReadbackError::Limit)?
            > envelope
        {
            return Err(client::render::backend::ReadbackError::Limit);
        }
        for rgba_pixel in rgba.as_chunks::<4>().0 {
            pixels.push(
                ((rgba_pixel[0] as i32) << 16)
                    | ((rgba_pixel[1] as i32) << 8)
                    | rgba_pixel[2] as i32,
            );
        }
        if pixels.len() != pixels_len {
            return Err(client::render::backend::ReadbackError::Device);
        }
        drop(rgba);
        let width = i32::try_from(geometry.width())
            .map_err(|_| client::render::backend::ReadbackError::Limit)?;
        let height = i32::try_from(geometry.height())
            .map_err(|_| client::render::backend::ReadbackError::Limit)?;
        Ok((
            client::graphics::PixMap {
                width,
                height,
                pixels,
            },
            permit,
        ))
    }

    #[cfg(feature = "journal-paint-proof")]
    fn finish_journal_readback_error(
        &self,
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: HeadIdentity,
        error: client::render::backend::ReadbackError,
    ) -> client::render::backend::ReadbackError {
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        let mut queue_state = queue.lock();
        let error = if inner.head == Some(head) {
            error
        } else {
            client::render::backend::ReadbackError::Retired
        };
        if queue_state.resolving_head == Some(head) {
            queue_state.resolving_head = None;
        }
        queue_state.last_error = Some(error);
        error
    }

    #[cfg(feature = "journal-paint-proof")]
    fn record_journal_error(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        error: client::render::backend::ReadbackError,
    ) {
        queue.lock().last_error = Some(error);
    }

    #[cfg(feature = "journal-paint-proof")]
    fn refuse_journal_proof(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        error: client::render::backend::ReadbackError,
    ) -> bool {
        Self::record_journal_error(queue, error);
        false
    }

    #[cfg(feature = "journal-paint-proof")]
    fn cancel_journal_resources(
        queue: &parking_lot::Mutex<JournalProofQueue>,
        head: Option<HeadIdentity>,
    ) {
        let (pending, registration) = {
            let mut queue = queue.lock();
            let matches_head = |candidate: HeadIdentity| head.is_none_or(|head| candidate == head);
            let pending = if queue
                .pending
                .as_ref()
                .is_some_and(|pending| matches_head(pending.head))
            {
                queue.pending.take()
            } else {
                None
            };
            let registration = if queue
                .registration
                .as_ref()
                .is_some_and(|registration| matches_head(registration.head))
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

    /// Publish scene validity and a recovered fault with the exact output.
    /// GPU authority is always read from its submitted present token.
    pub(crate) fn publish_with_status(
        &self,
        head: HeadIdentity,
        frame: FrameOutput,
        status: FramePaintStatus,
    ) -> bool {
        #[cfg(feature = "journal-paint-proof")]
        if let Some(queue) = &self.proof_frames {
            return self.publish_proof(queue, head, frame, None, status);
        }
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head != Some(head) {
            return false;
        }
        if !frame.is_fresh() {
            inner.render_fault = frame.render_fault();
            return false;
        }
        let Some(generation) = self.frame_generation.load(Ordering::Relaxed).checked_add(1) else {
            inner.render_fault =
                Some(client::render::backend::RenderFault::MailboxSequenceExhausted);
            return false;
        };
        let (present_token, has_valid_scene) = match &frame {
            FrameOutput::Texture(handle) => (handle.present_token(), handle.has_valid_scene()),
            FrameOutput::PixMap(_) => (None, status.cpu_has_valid_scene),
            FrameOutput::Refused(_) => return false,
        };
        let presented = PresentedFrame {
            output: frame,
            stamp: FrameStamp {
                head,
                mailbox_sequence: generation,
                present_token,
                has_valid_scene,
            },
            #[cfg(feature = "render-diagnostics")]
            roi: client::render::diagnostics::take_thread_pixel_roi(),
        };
        inner.render_fault = status.recovered_fault;
        inner.frame = Some(presented);
        self.frame_generation.store(generation, Ordering::Relaxed);
        true
    }

    /// `head` attached: from now on its frames are accepted, and a refusal
    /// shown for this slot is over.
    pub(crate) fn attach_head(&self, head: HeadIdentity) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        #[cfg(feature = "journal-paint-proof")]
        if inner.head != Some(head) {
            if let Some(queue) = &self.proof_frames {
                Self::cancel_journal_resources(queue, inner.head);
            }
        }
        inner.head = Some(head);
        inner.refused = None;
        inner.render_fault = None;
        #[cfg(feature = "draw-memory-profile")]
        {
            inner.render_bytes_request = None;
            inner.render_bytes_sample = None;
        }
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        {
            inner.fair_stats = None;
        }
    }

    /// `head` retired at a detach: stop accepting its frames and drain the
    /// mailbox (the frame is dropped before the head's backend). One critical
    /// section, so the drain cannot take a frame a later head published.
    pub(crate) fn retire_head(&self, head: HeadIdentity) -> Option<FrameOutput> {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head == Some(head) {
            #[cfg(feature = "journal-paint-proof")]
            if let Some(queue) = &self.proof_frames {
                Self::cancel_journal_resources(queue, Some(head));
            }
            inner.head = None;
            inner.render_fault = None;
            #[cfg(feature = "draw-memory-profile")]
            {
                inner.render_bytes_request = None;
                inner.render_bytes_sample = Some(Default::default());
            }
        }
        Self::take_locked(&mut inner)
    }

    /// `head` ended with its slot loop: stop accepting its frames, but keep
    /// the last one for the consumer.
    pub(crate) fn release_head(&self, head: HeadIdentity) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head == Some(head) {
            #[cfg(feature = "journal-paint-proof")]
            if let Some(queue) = &self.proof_frames {
                Self::cancel_journal_resources(queue, Some(head));
            }
            inner.head = None;
            inner.render_fault = None;
            #[cfg(feature = "draw-memory-profile")]
            {
                inner.render_bytes_request = None;
                inner.render_bytes_sample = Some(Default::default());
            }
        }
    }

    /// Record why the slot's draw request has no head, or clear it.
    pub(crate) fn set_refusal(&self, refusal: Option<RenderRefusal>) {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .refused = refusal;
    }

    /// The attached head whose frames this mailbox accepts, if any.
    pub fn head(&self) -> Option<HeadIdentity> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .head
    }

    /// Why this slot draws no picture though its draw policy is on: the
    /// render service refused its head. Shown in the slot's own cell.
    pub fn refusal(&self) -> Option<RenderRefusal> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .refused
    }

    /// A failed paint leaves the previous picture and its generation intact.
    pub fn render_fault(&self) -> Option<client::render::backend::RenderFault> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .render_fault
    }

    /// Request an allocation-free owner census on the slot thread. A request
    /// supersedes older in-flight samples; a detached slot owns no renderer.
    #[cfg(feature = "draw-memory-profile")]
    pub fn request_render_bytes_sample(&self) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        inner.render_bytes_sample = None;
        inner.render_bytes_request = None;
        let Some(request) = inner.next_render_bytes_request else {
            return;
        };
        inner.next_render_bytes_request = request.checked_add(1);
        if inner.head.is_some() {
            inner.render_bytes_request = Some(request);
        } else {
            inner.render_bytes_sample = Some(Default::default());
        }
    }

    #[cfg(feature = "draw-memory-profile")]
    pub fn render_bytes_sample(&self) -> Option<client::render::budget::RenderBytes> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .render_bytes_sample
    }

    #[cfg(feature = "draw-memory-profile")]
    pub(crate) fn render_output_storage_bytes(&self) -> usize {
        match self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .frame
            .as_ref()
        {
            Some(PresentedFrame {
                output: FrameOutput::PixMap(pixmap),
                ..
            }) => pixmap.pixels.capacity() * std::mem::size_of::<i32>(),
            _ => 0,
        }
    }

    #[cfg(feature = "draw-memory-profile")]
    pub(crate) fn render_bytes_request(&self, head: HeadIdentity) -> Option<u64> {
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        (inner.head == Some(head))
            .then_some(inner.render_bytes_request)
            .flatten()
    }

    #[cfg(feature = "draw-memory-profile")]
    pub(crate) fn publish_render_bytes_sample(
        &self,
        head: HeadIdentity,
        request: u64,
        sample: client::render::budget::RenderBytes,
    ) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head == Some(head) && inner.render_bytes_request == Some(request) {
            inner.render_bytes_request = None;
            inner.render_bytes_sample = Some(sample);
        }
    }

    /// The latest fixed-size sample for this mailbox's render generation.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn fair_stats(&self) -> Option<crate::render_head::HeadFairStats> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .fair_stats
    }

    /// Start diagnostic gap accounting without changing the actual consume timestamp.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn begin_scene_gap_window(&self, start: std::time::Instant) -> bool {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        let Some(sample) = inner.fair_stats.as_mut() else {
            return false;
        };
        sample.begin_scene_gap_window(start);
        true
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub(crate) fn publish_fair_stats(&self, mut sample: crate::render_head::HeadFairStats) {
        let mut inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        if inner.head == Some(sample.identity()) {
            if let Some(previous) = inner.fair_stats {
                sample.inherit_scene_gap_window(previous);
            }
            inner.fair_stats = Some(sample);
        }
    }

    /// Move output, stamp and ROI together. A subsequent publish cannot
    /// replace any part of this accepted frame.
    pub fn take_presented(&self) -> Option<PresentedFrame> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .frame
            .take()
    }

    /// Output-only convenience for callers that do not claim scene-proof
    /// authority. The envelope's diagnostics leave with the output.
    pub fn take(&self) -> Option<FrameOutput> {
        self.take_presented().map(PresentedFrame::into_output)
    }

    fn take_locked(inner: &mut Mailbox) -> Option<FrameOutput> {
        inner.frame.take().map(PresentedFrame::into_output)
    }
    /// CPU path: pack the latest `PixMap`'s pixels via `pack_rgb` (765×503,
    /// same shape the panel's texture upload expects). Empty when nothing
    /// was stored yet, the frame is `FrameOutput::Texture`, or the `PixMap`
    /// is not full-applet sized.
    pub fn snapshot(&self) -> Vec<u32> {
        let n = (APPLET_W * APPLET_H) as usize;
        let inner = self
            .inner
            .lock()
            .expect("frame mailbox lock is never poisoned");
        let mut out = Vec::with_capacity(n);
        if let Some(PresentedFrame {
            output: FrameOutput::PixMap(pix),
            ..
        }) = &inner.frame
        {
            if pix.width == APPLET_W && pix.height == APPLET_H && pix.pixels.len() >= n {
                for src in pix.pixels.iter().take(n) {
                    out.push(pack_rgb(*src));
                }
            }
        }
        out
    }
    /// Bumps on every accepted [`FrameBuf::publish`]. The panel skips uploads while
    /// this stays unchanged (avoids Poll-spin on a frozen blit).
    pub fn generation(&self) -> u64 {
        self.frame_generation.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub enum InputEv {
    Move { x: i32, y: i32 },
    Down { button: i32, x: i32, y: i32 },
    Up,
    Key { down: bool, ch: i32 },
}

pub fn map_image_to_applet(
    local_x: f32,
    local_y: f32,
    image_w: f32,
    image_h: f32,
) -> Option<(i32, i32)> {
    if image_w <= 0.0 || image_h <= 0.0 {
        return None;
    }
    if local_x < 0.0 || local_y < 0.0 || local_x > image_w || local_y > image_h {
        return None;
    }
    let x = ((local_x / image_w) * APPLET_W as f32).floor() as i32;
    let y = ((local_y / image_h) * APPLET_H as f32).floor() as i32;
    let x = x.clamp(0, APPLET_W - 1);
    let y = y.clamp(0, APPLET_H - 1);
    Some((x, y))
}

/// Who owns `GameShell` click/held bits. User and Script never share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseOwner {
    None,
    User,
    Script { generation: u64, seq: u64 },
}

/// Ownership of one held key. User and script state never share a bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOwner {
    None,
    User,
    Script { ticket: u64 },
}

/// A winning human left-click's movement intent, not proof of a sent packet.
/// Classified against the displayed client state before mainloop changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ManualMoveIntent {
    Viewport,
    WorldMenu,
    Minimap,
}

impl ManualMoveIntent {
    fn classify(client: &client::client::Client, owner: MouseOwner) -> Option<Self> {
        use client::client::MiniMenuAction;
        if owner != MouseOwner::User || !client.ingame || client.shell.mouse_click_button != 1 {
            return None;
        }
        let (x, y) = (client.shell.mouse_click_x, client.shell.mouse_click_y);
        // mouse_loop can dismiss a menu and minimap_loop can still walk
        // from the same click. Main modals do not disable the minimap.
        if client.minimap_state == 0 && client::client::Client::minimap_hit(x, y).is_some() {
            return Some(Self::Minimap);
        }
        if client.main_modal_id != -1 {
            return None;
        }
        if client.is_menu_open {
            if client.menu_area != 0 {
                return None;
            }
            let row = client.menu_option_at(x, y)?;
            let mut action = *client.menu_action.get(row as usize)?;
            if action >= MiniMenuAction::_PRIORITY {
                action -= MiniMenuAction::_PRIORITY;
            }
            // Cancel and Examine rows never take over: they act in place or
            // do nothing. Every other chosen world-menu row still qualifies.
            if matches!(
                action,
                MiniMenuAction::CANCEL
                    | MiniMenuAction::OP_LOC6
                    | MiniMenuAction::OP_NPC6
                    | MiniMenuAction::OP_OBJ6
            ) {
                return None;
            }
            return Some(Self::WorldMenu);
        }
        client::client::Client::world_viewport_hit(x, y).then_some(Self::Viewport)
    }
}

struct ScriptMouseEv {
    generation: u64,
    seq: u64,
    down: bool,
    button: i32,
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
struct ScriptMouseGesture {
    generation: u64,
    seq: u64,
}

struct MouseState {
    q: VecDeque<ScriptMouseEv>,
    gestures: VecDeque<ScriptMouseGesture>,
    next_seq: u64,
    held: MouseOwner,
    pending: MouseOwner,
    overflow: bool,
    // Fits the existing alignment padding; no gesture queue or per-slot growth.
    manual_move_intent: Option<ManualMoveIntent>,
}

impl MouseState {
    fn new() -> Self {
        Self {
            q: VecDeque::new(),
            gestures: VecDeque::new(),
            next_seq: 0,
            held: MouseOwner::None,
            pending: MouseOwner::None,
            overflow: false,
            manual_move_intent: None,
        }
    }
}

/// Total pending script-mouse events per slot (not per isolate batch).
const SCRIPT_MOUSE_QUEUE_CAP: usize = 32;

struct UserInput {
    rx: Option<Receiver<InputEv>>,
    keyboard_enabled: bool,
    release_pending: bool,
    /// Keys this user channel applied. The release latch must not clear
    /// `key_held` bits set with `GameShell::apply_key` outside `SlotInput`.
    held_keys: [bool; 128],
    script_key: Option<(u64, i32)>,
    user_key_down: u128,
}

impl UserInput {
    /// A detach survives receiver replacement and disable/re-enable before
    /// the consumer runs. Buffered presses belong to the detached input.
    fn detach(&mut self) {
        self.release_pending = true;
        if let Some(rx) = &self.rx {
            while rx.try_recv().is_ok() {}
        }
    }

    fn note_key(&mut self, ch: i32, down: bool) {
        if ch > 0 && ch < 128 {
            self.held_keys[ch as usize] = down;
            if down {
                self.user_key_down |= 1_u128 << ch;
            }
        }
    }

    fn release_held_keys(&mut self, shell: &mut GameShell) {
        for (ch, held) in self.held_keys.iter_mut().enumerate().skip(1) {
            if *held {
                if !self.script_key.is_some_and(|(_, key)| key == ch as i32) {
                    shell.apply_key(false, 0, ch as i32);
                }
                *held = false;
            }
        }
    }
}

pub struct SlotInput {
    enabled: AtomicBool,
    /// 50 fps frame-cadence latch: the panel's sidecar-50 pref sets this
    /// so a draw-on wall/grid member stays on the 20 ms loop and paints
    /// every tick (host-side; the old `SlotLoop::full_rate` stub moved
    /// here so the panel can reach it).
    full_rate: AtomicBool,
    render_focused: AtomicBool,
    /// Per-slot CpuPix3D (else GPU). Applied when the slot lazily builds
    /// its `Renderer` — flipping it on a live slot drops + reattaches the
    /// head (the `Client` and its socket stay up).
    prefer_cpu: AtomicBool,
    /// Serializes detach/replace with applying user input to the shell.
    rx: Mutex<UserInput>,
    /// SlotScript publishes/revokes; consume holds this across latch.
    /// Lock order: authority, then [`Self::rx`], then [`Self::mouse`].
    authority: Arc<NativeInputAuthority>,
    mouse: Mutex<MouseState>,
    /// Guardian / `!up` gate set by the slot thread before consume.
    /// Default true so capture-off catalog slots still consume script mouse.
    host_consume_allowed: AtomicBool,
    pub(crate) input_observation: crate::input_observation::InputObservation,
}

impl SlotInput {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            enabled: AtomicBool::new(false),
            full_rate: AtomicBool::new(false),
            render_focused: AtomicBool::new(false),
            prefer_cpu: AtomicBool::new(false),
            rx: Mutex::new(UserInput {
                rx: None,
                keyboard_enabled: true,
                release_pending: false,
                held_keys: [false; 128],
                script_key: None,
                user_key_down: 0,
            }),
            authority: NativeInputAuthority::new(),
            mouse: Mutex::new(MouseState::new()),
            host_consume_allowed: AtomicBool::new(true),
            input_observation: Default::default(),
        })
    }

    pub fn authority(&self) -> Arc<NativeInputAuthority> {
        Arc::clone(&self.authority)
    }

    pub fn set_host_consume_allowed(&self, on: bool) {
        self.host_consume_allowed.store(on, Ordering::Release);
    }
    pub fn set_enabled(&self, on: bool) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if !on || !self.enabled.load(Ordering::Relaxed) {
            user.detach();
        }
        self.enabled.store(on, Ordering::Relaxed);
    }
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Panel/window keyboard focus is independent of mouse click-through.
    /// Losing it detaches outstanding user holds; new mouse input still
    /// works while new keys are gated. No queued synthetic ups are needed.
    /// Re-enable latches that release without discarding undrained click-through.
    pub fn set_keyboard_enabled(&self, on: bool) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if user.keyboard_enabled != on {
            if on {
                user.release_pending = true;
            } else {
                user.detach();
            }
            user.keyboard_enabled = on;
        }
    }
    pub fn set_full_rate(&self, on: bool) {
        self.full_rate.store(on, Ordering::Relaxed);
    }
    pub fn full_rate(&self) -> bool {
        self.full_rate.load(Ordering::Relaxed)
    }
    /// The actual Game-pane focus, independent of render cadence.
    pub fn set_render_focused(&self, on: bool) {
        self.render_focused.store(on, Ordering::Relaxed);
    }
    pub fn render_focused(&self) -> bool {
        self.render_focused.load(Ordering::Relaxed)
    }
    pub fn set_prefer_cpu(&self, on: bool) {
        self.prefer_cpu.store(on, Ordering::Relaxed);
    }
    pub fn prefer_cpu(&self) -> bool {
        self.prefer_cpu.load(Ordering::Relaxed)
    }
    /// Replace the user receiver. Releases keys this channel held and does
    /// not re-press a key the operator is still holding.
    pub fn connect_rx(&self, rx: Receiver<InputEv>) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        user.detach();
        user.rx = Some(rx);
    }
    pub fn disconnect_rx(&self) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        user.detach();
        user.rx = None;
    }
    pub fn drain(&self, shell: &mut GameShell) {
        self.drain_user(shell);
    }

    fn drain_user(&self, shell: &mut GameShell) {
        self.apply_user(shell, false);
    }

    fn release_user_mouse(shell: &mut GameShell, mouse: &mut MouseState) {
        if mouse.held == MouseOwner::User {
            shell.apply_mouse_up();
            mouse.held = MouseOwner::None;
        }
    }

    fn apply_user(&self, shell: &mut GameShell, discard: bool) {
        // Hold both locks through apply: a detach cannot race a batch of
        // already-collected downs back into the shell after its release.
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        if user.release_pending {
            user.release_held_keys(shell);
            Self::release_user_mouse(shell, &mut mouse);
            if mouse.pending == MouseOwner::User {
                shell.clear_unlatched_click();
                mouse.pending = MouseOwner::None;
            }
            user.release_pending = false;
        }
        let enabled = !discard && self.enabled.load(Ordering::Relaxed);
        loop {
            let ev = {
                let Some(rx) = user.rx.as_ref() else {
                    return;
                };
                match rx.try_recv() {
                    Ok(ev) => ev,
                    Err(_) => break,
                }
            };
            match ev {
                InputEv::Move { x, y } if enabled => shell.apply_mouse_move(x, y),
                InputEv::Down { button, x, y } if enabled => {
                    self.foreign_local_input();
                    shell.apply_mouse_down(button, x, y);
                    mouse.held = MouseOwner::User;
                    mouse.pending = MouseOwner::User;
                }
                InputEv::Up => Self::release_user_mouse(shell, &mut mouse),
                InputEv::Key { down, ch } if !down || (enabled && user.keyboard_enabled) => {
                    if down {
                        self.foreign_local_input();
                    }
                    if down
                        || user.held_keys.get(ch as usize).copied().unwrap_or(false)
                        || !user.script_key.is_some_and(|(_, key)| key == ch)
                    {
                        shell.apply_key(down, 0, ch);
                    }
                    user.note_key(ch, down);
                }
                InputEv::Move { .. } | InputEv::Down { .. } | InputEv::Key { .. } => {}
            }
        }
    }

    /// Drop user input buffered during a login wait/handshake so presses
    /// cannot act on the next title. Apply releases and any pending detach
    /// through the same consumer path as ordinary frames.
    pub fn discard_user(&self, shell: &mut GameShell) {
        self.apply_user(shell, true);
    }

    /// Map frozen/script client coordinates onto applet pixels.
    /// Refuses non-finite, negative, outside, and non-left buttons.
    /// DOM 0/1 → Java button 1. Does not truncate before the bounds check.
    pub fn map_script_mouse(x: f64, y: f64, button: i32) -> Option<(i32, i32, i32)> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if button != 0 && button != 1 {
            return None;
        }
        if x < 0.0 || y < 0.0 || x > f64::from(APPLET_W) || y > f64::from(APPLET_H) {
            return None;
        }
        let ax = x.floor() as i32;
        let ay = y.floor() as i32;
        if !(0..APPLET_W).contains(&ax) || !(0..APPLET_H).contains(&ay) {
            return None;
        }
        Some((ax, ay, 1))
    }

    pub fn enqueue_script_mouse(&self, down: bool, x: f64, y: f64, button: i32) {
        let identity = self.authority.lock().identity();
        self.enqueue_script_mouse_at(identity, down, x, y, button);
    }

    /// Enqueue a mouse event that already carries its production identity.
    /// Does not restamp the live permit onto stale work.
    pub fn enqueue_script_mouse_at(&self, identity: u64, down: bool, x: f64, y: f64, button: i32) {
        let permit = self.authority.lock();
        let Some((ax, ay, java_btn)) = Self::map_script_mouse(x, y, button) else {
            return;
        };
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        let pair = if down {
            if !permit.eligible() || identity != permit.identity() {
                return;
            }
            if mouse.gestures.len() >= SCRIPT_MOUSE_QUEUE_CAP {
                mouse.overflow = true;
                mouse.q.clear();
                mouse.gestures.clear();
                return;
            }
            let pair = ScriptMouseGesture {
                generation: identity,
                seq: mouse.next_seq,
            };
            mouse.next_seq = mouse.next_seq.wrapping_add(1);
            mouse.gestures.push_back(pair);
            pair
        } else {
            let Some(pos) = mouse
                .gestures
                .iter()
                .position(|pair| pair.generation == identity)
            else {
                return;
            };
            let pair = mouse.gestures.remove(pos).expect("mouse gesture position");
            if !permit.eligible() || identity != permit.identity() {
                return;
            }
            pair
        };
        if mouse.q.len() >= SCRIPT_MOUSE_QUEUE_CAP {
            mouse.overflow = true;
            mouse.q.clear();
            mouse.gestures.clear();
            return;
        }
        mouse.q.push_back(ScriptMouseEv {
            generation: pair.generation,
            seq: pair.seq,
            down,
            button: java_btn,
            x: ax,
            y: ay,
        });
    }

    /// User drain, script consume, latch. Holds the authority mutex across
    /// apply + latch and returns the winning click owner, not the held owner.
    pub fn consume_native_frame(&self, shell: &mut GameShell) -> MouseOwner {
        let mut permit = self.authority.lock();
        self.drain_user(shell);
        self.consume_script_key(shell, &mut permit, Instant::now());
        self.consume_script_mouse(shell, &permit);
        shell.latch_click();
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        let owner = mouse.pending;
        mouse.pending = MouseOwner::None;
        mouse.manual_move_intent = None;
        owner
    }

    pub(crate) fn classify_manual_move_intent(
        &self,
        client: &client::client::Client,
        owner: MouseOwner,
    ) {
        if let Some(intent) = ManualMoveIntent::classify(client, owner) {
            self.mouse
                .lock()
                .expect("user mouse state lock is never poisoned")
                .manual_move_intent = Some(intent);
        }
    }

    /// Take the pre-mainloop click fact once, before frontend and script follow.
    /// A subsequent native frame replaces an untaken fact rather than replaying it.
    pub fn take_manual_move_intent(&self) -> Option<ManualMoveIntent> {
        self.mouse
            .lock()
            .expect("user mouse state lock is never poisoned")
            .manual_move_intent
            .take()
    }

    /// Current physical-input owner, without allocating an observer.
    pub fn key_owner(&self, ch: i32) -> KeyOwner {
        let user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if user.held_keys.get(ch as usize).copied().unwrap_or(false) {
            KeyOwner::User
        } else if let Some((ticket, _)) = user.script_key.filter(|(_, key)| *key == ch) {
            KeyOwner::Script { ticket }
        } else {
            KeyOwner::None
        }
    }

    /// Session teardown releases keys through the same ownership rules.
    pub fn cancel_native_keys(&self, shell: &mut GameShell) {
        let mut permit = self.authority.lock();
        permit.cancel_keys();
        self.consume_script_key(shell, &mut permit, Instant::now());
    }

    pub(crate) fn key_input_active(&self) -> bool {
        self.authority.lock().pending_key().is_some()
            || self
                .rx
                .lock()
                .expect("user input queue lock is never poisoned")
                .script_key
                .is_some()
    }

    fn consume_script_key(
        &self,
        shell: &mut GameShell,
        permit: &mut NativeInputPermit,
        now: Instant,
    ) {
        let mut user = self
            .rx
            .lock()
            .expect("user input queue lock is never poisoned");
        if permit.pending_key().is_some_and(|(_, key)| {
            let ch = key.shell_char();
            user.held_keys[ch as usize] || user.user_key_down & (1_u128 << ch) != 0
        }) {
            permit.cancel_keys();
        }
        user.user_key_down = 0;
        let next = permit.consume_key(now, self.host_consume_allowed.load(Ordering::Acquire));
        let next = next.map(|(ticket, key)| (ticket, key.shell_char()));
        if user.script_key != next {
            if let Some((_, ch)) = user.script_key.take() {
                if !user.held_keys[ch as usize] {
                    shell.apply_key(false, 0, ch);
                }
            }
            if let Some((_, ch)) = next {
                self.foreign_local_input();
                shell.apply_key(true, 0, ch);
            }
            user.script_key = next;
        }
    }

    fn consume_script_mouse(&self, shell: &mut GameShell, permit: &NativeInputPermit) {
        let mut mouse = self
            .mouse
            .lock()
            .expect("user mouse state lock is never poisoned");
        let host_ok = self.host_consume_allowed.load(Ordering::Acquire);
        let script_ok = permit.eligible() && host_ok;

        let release_script = |shell: &mut GameShell, mouse: &mut MouseState| {
            if matches!(mouse.held, MouseOwner::Script { .. }) {
                shell.apply_mouse_up();
                mouse.held = MouseOwner::None;
            }
            if matches!(mouse.pending, MouseOwner::Script { .. }) {
                shell.clear_unlatched_click();
                mouse.pending = MouseOwner::None;
            }
        };

        if mouse.overflow {
            release_script(shell, &mut mouse);
            mouse.q.clear();
            mouse.overflow = false;
            if !script_ok {
                return;
            }
        }

        if !script_ok {
            release_script(shell, &mut mouse);
            mouse.q.clear();
            return;
        }

        let live = permit.identity();
        if let MouseOwner::Script { generation, .. } = mouse.held {
            if generation != live {
                release_script(shell, &mut mouse);
            }
        }
        mouse.q.retain(|ev| ev.generation == live);

        let pending: Vec<ScriptMouseEv> = mouse.q.drain(..).collect();
        for ev in pending {
            if ev.down {
                if mouse.pending != MouseOwner::None || matches!(mouse.held, MouseOwner::User) {
                    continue;
                }
                self.foreign_local_input();
                shell.apply_mouse_down(ev.button, ev.x, ev.y);
                let owner = MouseOwner::Script {
                    generation: ev.generation,
                    seq: ev.seq,
                };
                mouse.held = owner;
                mouse.pending = owner;
            } else if matches!(
                mouse.held,
                MouseOwner::Script { generation, seq }
                    if generation == ev.generation && seq == ev.seq
            ) {
                shell.apply_mouse_up();
                mouse.held = MouseOwner::None;
            }
        }
    }
}

/// Cumulative slot-wake delivery counters used for real calibration captures.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotWakeSnapshot {
    successful_writes: u64,
    drained_bytes: u64,
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
impl SlotWakeSnapshot {
    pub const fn successful_writes(self) -> u64 {
        self.successful_writes
    }

    pub const fn drained_bytes(self) -> u64 {
        self.drained_bytes
    }
}

struct WakeState {
    tx: WakeStream,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    successful_writes: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    drained_bytes: AtomicU64,
}

impl WakeState {
    fn new(tx: WakeStream) -> Self {
        Self {
            tx,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            successful_writes: AtomicU64::new(0),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            drained_bytes: AtomicU64::new(0),
        }
    }
}

/// Per-slot control wake: the panel/host-play side holds [`SlotWake`] ends
/// and `wake()`s a parked slot thread (focus/draw/stop/spawn); the slot
/// thread hands the [`SlotPark`] end to [`Host::run_client`], which polls
/// its wait handle next to the client socket inside the idle park. Unix
/// uses a socketpair; Windows uses an owned nonblocking loopback TCP pair
/// with peer identity checked. The payload is an empty kick — the parker
/// re-reads shared state after waking.
#[derive(Clone)]
pub struct SlotWake {
    state: Arc<WakeState>,
}

/// The slot-thread end of the control channel. Not shared: one per parked
/// thread, polled by [`Host::run_client`].
pub struct SlotPark {
    rx: WakeStream,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    wake: Weak<WakeState>,
}

/// Create a control-wake channel pair. A [`SlotWake::wake`] writes a byte
/// that fires a readability wait on [`SlotPark`].
pub fn wake_channel() -> (SlotWake, SlotPark) {
    #[cfg(unix)]
    {
        let (tx, rx) = UnixStream::pair().expect("socketpair for slot wake");
        let _ = tx.set_nonblocking(true);
        let _ = rx.set_nonblocking(true);
        wake_pair(tx, rx)
    }
    #[cfg(windows)]
    {
        // Fail loudly: a blocking wake pair can stall kick/drain.
        let (tx, rx) = loopback_tcp_pair().expect("loopback TCP pair for slot wake");
        wake_pair(tx, rx)
    }
}

fn wake_pair(tx: WakeStream, rx: WakeStream) -> (SlotWake, SlotPark) {
    let state = Arc::new(WakeState::new(tx));
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    let wake = Arc::downgrade(&state);
    (
        SlotWake { state },
        SlotPark {
            rx,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            wake,
        },
    )
}

/// Owned nonblocking loopback TCP pair. The accepted peer address must
/// match the connector's local address so a stray connection cannot own
/// the park end. Both ends are nonblocking + TCP_NODELAY (Nagle off) so
/// kick latency is not delayed-ACK bound.
#[cfg(windows)]
fn loopback_tcp_pair() -> std::io::Result<(TcpStream, TcpStream)> {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let client = TcpStream::connect(addr)?;
    let client_local = client.local_addr()?;
    let (server, peer) = listener.accept()?;
    if peer != client_local {
        return Err(std::io::Error::other(format!(
            "wake pair peer mismatch: accepted {peer}, expected {client_local}"
        )));
    }
    if server.peer_addr()? != client_local {
        return Err(std::io::Error::other("wake pair server peer_addr mismatch"));
    }
    // Writer end is `client` (SlotWake); set both ends.
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    client.set_nonblocking(true)?;
    server.set_nonblocking(true)?;
    Ok((client, server))
}

impl SlotWake {
    /// Wake a parked slot thread: one byte on the control stream. Nonblocking
    /// and best-effort — a full wake buffer (only possible if the parker
    /// stopped draining) or a dead slot just drops the kick.
    pub fn wake(&self) {
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if matches!((&self.state.tx).write(&[1]), Ok(1)) {
            self.state.successful_writes.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(not(any(feature = "render-diagnostics", feature = "render-test-hooks")))]
        let _ = (&self.state.tx).write(&[1]);
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn snapshot(&self) -> SlotWakeSnapshot {
        SlotWakeSnapshot {
            successful_writes: self.state.successful_writes.load(Ordering::Relaxed),
            drained_bytes: self.state.drained_bytes.load(Ordering::Relaxed),
        }
    }
}

impl api::identity::Notifier for SlotWake {
    fn notify(&self, _: api::identity::Notice) {
        self.wake();
    }
}

impl SlotPark {
    /// The wake end's fd, for the slot thread's `poll(2)`.
    #[cfg(unix)]
    pub fn fd(&self) -> RawFd {
        self.rx.as_raw_fd()
    }

    /// The wake end as a Windows `SOCKET` for `WSAPoll`.
    #[cfg(windows)]
    pub fn raw_socket(&self) -> RawSocket {
        self.rx.as_raw_socket()
    }

    /// Handle used by the host idle park.
    pub(crate) fn wait_handle(&self) -> WaitHandle {
        #[cfg(unix)]
        {
            self.fd()
        }
        #[cfg(windows)]
        {
            self.raw_socket()
        }
    }

    /// Block until a wake byte is readable or `timeout` elapses.
    /// Returns true when the control end is readable (including hangup).
    /// Wraps one stack wait entry — no heap.
    pub fn wait_readable(&self, timeout: Duration) -> bool {
        wait_readable(&[self.wait_handle()], timeout)[0]
    }

    /// Drain any queued wake bytes so a burst of kicks cannot fill the
    /// control-stream buffer.
    pub fn drain(&self) {
        let mut b = [0u8; 64];
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        let mut drained = 0u64;
        while let Ok(n) = (&self.rx).read(&mut b) {
            if n == 0 {
                break;
            }
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            {
                drained = drained.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
            }
        }
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if let Some(wake) = self.wake.upgrade() {
            wake.drained_bytes.fetch_add(drained, Ordering::Relaxed);
        }
    }
}
