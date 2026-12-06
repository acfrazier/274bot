//! The recorded frame model: scenario position, origin stamp, owned pixel
//! allocations, the bounded text envelope, and the frame geometry checks
//! shared by the pump and the writer.

use client::render::backend::ReadbackPermit;

/// Whole-window readback label for recording frames. Distinct from every
/// scenario shot label so the render pass can route the capture to the
/// recorder instead of the PNG ledger.
pub(crate) const RECORD_LABEL: &str = "__headed_record_frame";

/// Scenario position for one recorded frame (owned so the sidecar line
/// outlives the runner lock).
#[derive(Debug, Clone)]
pub struct StepInfo {
    /// Current step index (0-based; `total` while proving/done).
    pub step: usize,
    /// Total run steps.
    pub total: usize,
    /// Current step (or phase) name.
    pub name: String,
    /// Runner dirty-snapshot increments across the run.
    pub tick: u32,
}

/// The origin identity carried with a whole-window recording frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordingStamp {
    /// Sequence assigned to the composed window paint copied by the readback.
    Window { paint_sequence: u64 },
}

/// One owned pixel allocation accepted by the encoder.
#[derive(Debug)]
pub enum EncoderPixels {
    /// GPU/window readback already in RGBA8 order.
    GpuRgba(Vec<u8>),
    /// CPU-owned packed pixels converted to RGBA in place.
    CpuRgba(Vec<i32>),
}

impl EncoderPixels {
    /// Borrow the original pixel allocation as RGBA bytes.
    pub fn rgba_bytes(&self) -> &[u8] {
        match self {
            Self::GpuRgba(bytes) => bytes,
            Self::CpuRgba(pixels) => bytemuck::cast_slice(pixels),
        }
    }

    /// Convert a CPU pixel allocation in place to opaque RGBA byte order.
    pub fn cpu_rgba(mut pixels: Vec<i32>) -> Self {
        for pixel in &mut pixels {
            let packed = *pixel as u32;
            *pixel = i32::from_ne_bytes([
                (packed >> 16) as u8,
                (packed >> 8) as u8,
                packed as u8,
                u8::MAX,
            ]);
        }
        Self::CpuRgba(pixels)
    }
}

/// Bounded UTF-8 text held by a queued recording frame.
#[derive(Clone, Debug)]
pub struct BoundedText<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for BoundedText<N> {
    fn default() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }
}

impl<const N: usize> BoundedText<N> {
    pub(super) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len])
            .expect("BoundedText only accepts complete UTF-8 strings")
    }
}

impl<const N: usize> std::fmt::Write for BoundedText<N> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let end = self.len.checked_add(text.len()).ok_or(std::fmt::Error)?;
        let target = self.bytes.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        target.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// One whole-window frame ready for the bounded encoder queue.
pub struct RecordFrame {
    /// Capture width in pixels.
    pub width: u32,
    /// Capture height in pixels.
    pub height: u32,
    /// One owned raw allocation, moved into the encoder queue.
    pub pixels: EncoderPixels,
    /// Exact UI paint copied by this frame.
    pub stamp: RecordingStamp,
    /// Charged until the raw frame enters the bounded encoder queue or drops.
    pub(super) readback_permit: Option<ReadbackPermit>,
}

impl std::fmt::Debug for RecordFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecordFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixels", &self.pixels)
            .field("stamp", &self.stamp)
            .field("readback_permit_held", &self.readback_permit.is_some())
            .finish()
    }
}

impl RecordFrame {
    /// Build a whole-window frame from the completed readback allocation.
    pub fn window_rgba(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        paint_sequence: u64,
        readback_permit: Option<ReadbackPermit>,
    ) -> Self {
        Self {
            width,
            height,
            pixels: EncoderPixels::GpuRgba(rgba),
            stamp: RecordingStamp::Window { paint_sequence },
            readback_permit,
        }
    }
}

pub(super) struct EncoderFrame {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: EncoderPixels,
    pub(super) sidecar_line: BoundedText<4096>,
    pub(super) stamp: RecordingStamp,
}

/// Metadata refusal from the bounded recording/capture path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordError {
    /// A name, output path, or sidecar line exceeds its explicit byte envelope.
    MetadataTooLarge,
    /// The raw frame geometry is outside the shared readback product envelope.
    Geometry,
    /// Another recording process still owns the recorder permit.
    RecorderBusy,
    /// No usable encoder binary is available.
    EncoderUnavailable,
    /// A recorder worker could not be created.
    WorkerStart,
    /// A capture duration is zero or cannot form an `Instant`.
    InvalidPolicy,
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MetadataTooLarge => "recording metadata exceeds its byte limit",
            Self::Geometry => "recording frame dimensions exceed the supported limit",
            Self::RecorderBusy => "another recording is still active",
            Self::EncoderUnavailable => "the recording encoder is unavailable",
            Self::WorkerStart => "a recording worker could not start",
            Self::InvalidPolicy => "the capture duration is invalid",
        })
    }
}

pub(super) fn checked_raw_frame_bytes(width: u32, height: u32) -> Option<usize> {
    let width = usize::try_from(width).ok()?;
    let height = usize::try_from(height).ok()?;
    let pixels = width.checked_mul(height)?;
    if pixels == 0 || pixels > client::render::backend::RECORD_MAX_RAW_PIXELS {
        return None;
    }
    let raw_bytes = pixels.checked_mul(4)?;
    if raw_bytes > client::render::backend::READBACK_MAX_STAGE_BYTES {
        return None;
    }
    let raw_row = width.checked_mul(4)?;
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let padded_row = raw_row.checked_add(alignment - 1)?.checked_div(alignment)? * alignment;
    let stage_bytes = padded_row.checked_mul(height)?;
    (stage_bytes <= client::render::backend::READBACK_MAX_STAGE_BYTES).then_some(raw_bytes)
}
