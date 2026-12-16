//! Whole-window capture domain: completed shots, actor fences and the
//! bounded ledger types [`super::shot_state::ShotState`] coordinates.

use std::fmt;
use std::mem;
use std::num::NonZeroUsize;
use std::sync::Weak;
use std::time::Duration;

use frontend_core::surface::{FrameBuf, FrameStamp};

use client_adapter::render::backend::{ConsumerFrame, ReadbackError, ReadbackPermit};

/// A completed whole-window capture: RGBA8 pixels plus the scenario's sidecar JSON. `window.rs`
/// never touches the filesystem; the panel frame writes it.
pub struct ShotCapture {
    pub label: String,
    pub snapshot_json: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Paint sequence whose complete window texture was copied.
    pub paint_sequence: u64,
    /// Frame authority held for an actor-tagged window capture.
    pub actor_stamp: Option<FrameStamp>,
    /// Copied from the readback job; never the current LIVE camera.
    #[cfg(feature = "render-diagnostics")]
    pub pixel_roi: Option<client_adapter::render::diagnostics::PixelRoiShotBind>,
    /// Keeps the process readback slot charged through output handoff.
    pub(crate) readback_permit: Option<ReadbackPermit>,
}

impl fmt::Debug for ShotCapture {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut capture = formatter.debug_struct("ShotCapture");
        capture
            .field("label", &self.label)
            .field("snapshot_json", &self.snapshot_json)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("rgba", &self.rgba)
            .field("paint_sequence", &self.paint_sequence)
            .field("actor_stamp", &self.actor_stamp);
        #[cfg(feature = "render-diagnostics")]
        capture.field("pixel_roi", &self.pixel_roi);
        capture
            .field("readback_permit_held", &self.readback_permit.is_some())
            .finish()
    }
}

impl ShotCapture {
    pub(super) fn metadata_bytes(&self) -> usize {
        let mut bytes = self.snapshot_json.capacity();
        if self.actor_stamp.is_some() {
            bytes = bytes.saturating_add(mem::size_of::<FrameStamp>());
        }
        #[cfg(feature = "render-diagnostics")]
        if let Some(pixel_roi) = self.pixel_roi.as_ref() {
            bytes = bytes.saturating_add(pixel_roi_metadata_bytes(pixel_roi));
        }
        bytes
    }
}

#[cfg(feature = "live-harness")]
pub(super) fn discard_capture_for_failure(capture: ShotCapture) -> String {
    let ShotCapture {
        label,
        snapshot_json,
        width: _,
        height: _,
        rgba,
        paint_sequence: _,
        actor_stamp: _,
        #[cfg(feature = "render-diagnostics")]
        pixel_roi,
        readback_permit,
    } = capture;
    drop(snapshot_json);
    drop(rgba);
    #[cfg(feature = "render-diagnostics")]
    drop(pixel_roi);
    drop(readback_permit);
    label
}

/// Identity and retained pixels accepted together for one actor capture.
pub struct ActorCaptureFence {
    pub(super) stamp: FrameStamp,
    mailbox: Weak<FrameBuf>,
    consumer: Option<ConsumerFrame>,
    pub(super) staged: bool,
}

impl ActorCaptureFence {
    pub fn new(
        stamp: FrameStamp,
        mailbox: Weak<FrameBuf>,
        consumer: Option<ConsumerFrame>,
    ) -> Result<Self, CaptureError> {
        if !stamp.has_valid_scene() {
            return Err(CaptureError::InvalidScene);
        }
        match (stamp.present_token(), consumer.as_ref()) {
            (None, None) => {}
            (Some(token), Some(frame))
                if frame.present_token() == token && frame.has_valid_scene() => {}
            (Some(_), Some(_)) => return Err(CaptureError::StaleHead),
            _ => return Err(CaptureError::StaleHead),
        }
        let fence = Self {
            stamp,
            mailbox,
            consumer,
            staged: false,
        };
        fence.validate_head()?;
        Ok(fence)
    }

    pub const fn stamp(&self) -> FrameStamp {
        self.stamp
    }

    pub fn consumer_frame(&self) -> Option<&ConsumerFrame> {
        self.consumer.as_ref()
    }

    fn validate_head(&self) -> Result<(), CaptureError> {
        self.mailbox
            .upgrade()
            .filter(|mailbox| mailbox.head() == Some(self.stamp.head()))
            .map(|_| ())
            .ok_or(CaptureError::StaleHead)
    }

    pub(super) fn validate_before_staging(&self) -> Result<(), CaptureError> {
        if self.staged {
            return Err(CaptureError::StaleHead);
        }
        self.validate_head()?;
        match (self.stamp.present_token(), self.consumer.as_ref()) {
            (None, None) => Ok(()),
            (Some(token), Some(frame))
                if frame.present_token() == token && frame.has_valid_scene() =>
            {
                Ok(())
            }
            _ => Err(CaptureError::StaleHead),
        }
    }

    pub(super) fn validate_after_staging(&self) -> Result<(), CaptureError> {
        if !self.staged || self.consumer.is_some() {
            return Err(CaptureError::StaleHead);
        }
        self.validate_head()
    }

    pub(super) fn release_consumer_after_staging(&mut self) {
        self.staged = true;
        drop(self.consumer.take());
    }

    pub(super) fn metadata_bytes(&self) -> usize {
        mem::size_of::<Self>()
    }
}

pub(super) struct AcceptedActorCapture {
    pub(super) actor: String,
    pub(super) fence: ActorCaptureFence,
}

pub(super) struct CaptureStamp {
    pub(super) paint_sequence: u64,
    #[cfg(feature = "render-diagnostics")]
    pub(super) pixel_roi: Option<client_adapter::render::diagnostics::PixelRoiShotBind>,
}

impl CaptureStamp {
    pub(super) fn metadata_bytes(&self) -> usize {
        mem::size_of::<Self>().saturating_add({
            #[cfg(feature = "render-diagnostics")]
            {
                self.pixel_roi.as_ref().map_or(0, pixel_roi_metadata_bytes)
            }
            #[cfg(not(feature = "render-diagnostics"))]
            {
                0
            }
        })
    }
}

#[cfg(feature = "render-diagnostics")]
fn pixel_roi_metadata_bytes(bind: &client_adapter::render::diagnostics::PixelRoiShotBind) -> usize {
    bind.meta
        .upload
        .as_ref()
        .map_or(0, |upload| upload.slot.capacity())
}

/// Observable ownership stage for one labeled capture. Terminal harnesses
/// use this ledger rather than a per-frame write count, so a completed shot
/// remains completed while a separate proof gate is still pending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShotStatus {
    Missing,
    Requested,
    ReadbackPending,
    WritePending,
    Written,
    Failed(String),
    FailedCapture(CaptureError),
}

/// Capture refusal at the bounded panel boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error("capture queue is full")]
    QueueFull,
    #[error("capture exceeds the configured byte envelope")]
    TooLarge,
    #[error("the process readback slot is busy")]
    Busy,
    #[error("capture deadline expired")]
    Expired,
    #[error("capture deadline overflows Instant")]
    DeadlineOverflow,
    #[error("capture policy contains an invalid zero duration")]
    InvalidPolicy,
    #[error("capture request is absent")]
    MissingActorRequest,
    #[error("capture belongs to a stale head")]
    StaleHead,
    #[error("capture requires a valid scene-2 frame")]
    InvalidScene,
    #[error("retained consumer refused capture: {0:?}")]
    Readback(ReadbackError),
    #[error("capture output failed")]
    Io,
    #[error("capture device operation failed")]
    Device,
    #[error("window paint sequence exhausted")]
    SequenceExhausted,
}

#[derive(Clone, Copy)]
pub(super) struct CapturePolicy {
    pub(super) metadata_limit: NonZeroUsize,
    pub(super) readback_timeout: Duration,
}

const DEFAULT_CAPTURE_METADATA_LIMIT: usize = 64 * 1024 * 1024;
const DEFAULT_CAPTURE_READBACK_TIMEOUT: Duration = Duration::from_secs(10);

impl Default for CapturePolicy {
    fn default() -> Self {
        Self {
            metadata_limit: NonZeroUsize::new(DEFAULT_CAPTURE_METADATA_LIMIT)
                .expect("default capture metadata limit is nonzero"),
            readback_timeout: DEFAULT_CAPTURE_READBACK_TIMEOUT,
        }
    }
}

pub(super) struct ActiveCapture {
    pub(super) label: Option<String>,
    pub(super) snapshot_json: String,
    pub(super) deadline: std::time::Instant,
    pub(super) paint_sequence: u64,
    pub(super) recording: bool,
    pub(super) actor_capture: bool,
    pub(super) stamp: Option<CaptureStamp>,
}

/// One labeled capture request. Pair terminal shots carry the actor that
/// must be the selected visible main actor before this job is promoted
/// into whole-window readback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotRequest {
    pub label: String,
    pub snapshot_json: String,
    pub actor: Option<String>,
    pub(super) deadline: Option<std::time::Instant>,
}

pub(super) struct TerminalStatus {
    pub(super) label: String,
    pub(super) outcome: TerminalOutcome,
}

pub(super) enum TerminalOutcome {
    Written,
    Failed(String),
    CaptureFailed(CaptureError),
}

pub(super) const CAPTURE_QUEUE: usize = 8;
pub(crate) const CAPTURE_NAME_BYTES: usize = 256;
pub(crate) const RECORD_LABEL: &str = "__headed_record_frame";

impl ShotRequest {
    pub(super) fn metadata_bytes(&self) -> usize {
        self.label
            .capacity()
            .saturating_add(self.snapshot_json.capacity())
            .saturating_add(self.actor.as_ref().map_or(0, String::capacity))
    }
}

impl ActiveCapture {
    pub(super) fn metadata_bytes(&self) -> usize {
        self.label
            .as_ref()
            .map_or(0, String::capacity)
            .saturating_add(self.snapshot_json.capacity())
            .saturating_add(self.stamp.as_ref().map_or(0, CaptureStamp::metadata_bytes))
    }
}

pub(super) fn map_readback_error(error: ReadbackError) -> CaptureError {
    match error {
        ReadbackError::Busy => CaptureError::Busy,
        ReadbackError::StalePresent | ReadbackError::Retired => CaptureError::StaleHead,
        ReadbackError::InvalidScene => CaptureError::InvalidScene,
        ReadbackError::Timeout => CaptureError::Expired,
        ReadbackError::Device => CaptureError::Device,
        ReadbackError::Ungated | ReadbackError::Limit | ReadbackError::IdentityExhausted => {
            CaptureError::TooLarge
        }
    }
}

pub(super) fn capture_error_message(error: CaptureError) -> &'static str {
    match error {
        CaptureError::QueueFull
        | CaptureError::TooLarge
        | CaptureError::Busy
        | CaptureError::Expired
        | CaptureError::DeadlineOverflow
        | CaptureError::InvalidPolicy => capture_envelope_error_message(error),
        CaptureError::MissingActorRequest
        | CaptureError::StaleHead
        | CaptureError::InvalidScene
        | CaptureError::Readback(_)
        | CaptureError::Io
        | CaptureError::Device
        | CaptureError::SequenceExhausted => capture_pipeline_error_message(error),
    }
}

fn capture_envelope_error_message(error: CaptureError) -> &'static str {
    match error {
        CaptureError::QueueFull => "capture queue is full",
        CaptureError::TooLarge => "capture exceeds the configured byte envelope",
        CaptureError::Busy => "process readback slot is busy",
        CaptureError::Expired => "capture deadline expired",
        CaptureError::DeadlineOverflow => "capture deadline overflows Instant",
        CaptureError::InvalidPolicy => "capture policy contains an invalid zero duration",
        _ => "capture queue is full",
    }
}

fn capture_pipeline_error_message(error: CaptureError) -> &'static str {
    match error {
        CaptureError::MissingActorRequest => "capture request is absent",
        CaptureError::StaleHead => "capture belongs to a stale head",
        CaptureError::InvalidScene => "capture requires a valid scene",
        CaptureError::Readback(_) => "retained consumer refused capture",
        CaptureError::Io => "capture output failed",
        CaptureError::Device => "capture device operation failed",
        CaptureError::SequenceExhausted => "window paint sequence exhausted",
        _ => "capture request is absent",
    }
}

pub(super) fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(super) fn copy_text_with_capacity(
    text: &str,
    max_capacity: usize,
) -> Result<String, CaptureError> {
    if text.len() > max_capacity {
        return Err(CaptureError::TooLarge);
    }
    let mut owned = String::new();
    owned
        .try_reserve_exact(text.len())
        .map_err(|_| CaptureError::QueueFull)?;
    if owned.capacity() > max_capacity {
        return Err(CaptureError::TooLarge);
    }
    owned.push_str(text);
    Ok(owned)
}
