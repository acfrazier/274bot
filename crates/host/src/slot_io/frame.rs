use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "journal-paint-proof")]
use super::journal::JournalProofQueue;
use crate::lock_order::Mutex as FrameMutex;
use crate::render::{HeadIdentity, RenderRefusal};
use client_adapter::client_types::{present::pack_rgb, APPLET_H, APPLET_W};
use client_adapter::render::backend::FrameOutput;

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
    pub(super) inner: FrameMutex<Mailbox>,
    pub(super) frame_generation: AtomicU64,
    #[cfg(feature = "journal-paint-proof")]
    pub(super) proof_frames: Option<parking_lot::Mutex<JournalProofQueue>>,
}

/// Identity and scene authority frozen with one accepted mailbox frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameStamp {
    pub(super) head: HeadIdentity,
    pub(super) mailbox_sequence: u64,
    pub(super) present_token: Option<client_adapter::render::backend::PresentToken>,
    pub(super) has_valid_scene: bool,
}

impl FrameStamp {
    pub const fn head(&self) -> HeadIdentity {
        self.head
    }

    pub const fn mailbox_sequence(&self) -> u64 {
        self.mailbox_sequence
    }

    pub const fn present_token(&self) -> Option<client_adapter::render::backend::PresentToken> {
        self.present_token
    }

    pub const fn has_valid_scene(&self) -> bool {
        self.has_valid_scene
    }
}

/// Single-consumer output, authority and diagnostics move as one envelope.
pub struct PresentedFrame {
    pub(super) output: FrameOutput,
    stamp: FrameStamp,
    #[cfg(feature = "render-diagnostics")]
    roi: Option<client_adapter::render::diagnostics::PixelRoiMeta>,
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
    pub fn roi(&self) -> Option<&client_adapter::render::diagnostics::PixelRoiMeta> {
        self.roi.as_ref()
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn take_roi(&mut self) -> Option<client_adapter::render::diagnostics::PixelRoiMeta> {
        self.roi.take()
    }
}

/// One lock owns the latest frame, the head allowed to publish it and,
/// under `render-diagnostics`, the sidecar that belongs to it. Publish and
/// take share this critical section so a later publish cannot attach a new
/// ROI to an earlier take.
pub(super) struct Mailbox {
    pub(super) frame: Option<PresentedFrame>,
    /// The attached head whose frames this mailbox accepts: set when the
    /// head attaches, cleared when it retires.
    pub(super) head: Option<HeadIdentity>,
    /// Why the slot's draw request has no head, while its attach is refused.
    refused: Option<RenderRefusal>,
    pub(super) render_fault: Option<client_adapter::render::backend::RenderFault>,
    #[cfg(feature = "draw-memory-profile")]
    pub(super) next_render_bytes_request: Option<u64>,
    #[cfg(feature = "draw-memory-profile")]
    pub(super) render_bytes_request: Option<u64>,
    #[cfg(feature = "draw-memory-profile")]
    pub(super) render_bytes_sample: Option<client_adapter::render::budget::RenderBytes>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub(super) draw_stats: Option<crate::render_head::HeadDrawStats>,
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
    pub(crate) cpu_has_valid_scene: bool,
    pub(crate) recovered_fault: Option<client_adapter::render::backend::RenderFault>,
}

impl FramePaintStatus {
    pub(crate) const fn new(
        cpu_has_valid_scene: bool,
        recovered_fault: Option<client_adapter::render::backend::RenderFault>,
    ) -> Self {
        Self {
            cpu_has_valid_scene,
            recovered_fault,
        }
    }
}

impl FrameBuf {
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
                draw_stats: None,
            }),
            frame_generation: AtomicU64::new(0),
            #[cfg(feature = "journal-paint-proof")]
            proof_frames: None,
        })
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
        self.publish_mailbox(head, frame, status)
    }

    fn publish_mailbox(
        &self,
        head: HeadIdentity,
        frame: FrameOutput,
        status: FramePaintStatus,
    ) -> bool {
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
                Some(client_adapter::render::backend::RenderFault::MailboxSequenceExhausted);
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
            roi: client_adapter::render::diagnostics::take_thread_pixel_roi(),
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
            inner.draw_stats = None;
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
    pub fn render_fault(&self) -> Option<client_adapter::render::backend::RenderFault> {
        self.inner
            .lock()
            .expect("frame mailbox lock is never poisoned")
            .render_fault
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
