use super::frame::FrameBuf;
#[cfg(feature = "draw-memory-profile")]
use super::frame::PresentedFrame;
#[cfg(feature = "draw-memory-profile")]
use crate::render::HeadIdentity;
#[cfg(feature = "draw-memory-profile")]
use client::render::backend::FrameOutput;

impl FrameBuf {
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
}
