//! Opt-in headed recording for any panel session.
//!
//! When `HEADED_RECORD=1`, the panel periodically stages one extra whole-
//! window readback through the same render-pass capture path as the
//! scenario shots (no second screenshot implementation) and pipes the raw
//! frames to an `ffmpeg` background process as H.264. A `--live` run and
//! an interactive session record the same way; only the sidecar's
//! scenario name differs (`interactive` without a live runner). Off by
//! default with zero cost when off: the per-frame check is a single
//! disabled branch.
//!
//! The frame loop never waits on disk or encoding: frames cross a bounded
//! channel with `try_send`, so a slow encoder drops a frame (counted)
//! instead of stalling the UI. The mp4 is finalized on PASS, FAIL and
//! window close, and a sidecar `.txt` maps video time to scenario step
//! and runner tick. A second sidecar, `settings.txt`, records one line
//! per saved-setting state change (pending, failed, cleared, saved) as
//! it happens, so a headed check can verify the save states by script.

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "render-diagnostics")]
use std::sync::atomic::{AtomicU64, AtomicUsize};
#[cfg(feature = "render-diagnostics")]
use std::sync::mpsc::TrySendError;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
#[cfg(feature = "render-diagnostics")]
use std::sync::TryLockError;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Env switch: `HEADED_RECORD=1` (also `true`/`yes`/`on`) enables recording.
pub const RECORD_ENV: &str = "HEADED_RECORD";
/// Env override for the capture cadence; frames per second, default 2.
pub const RECORD_FPS_ENV: &str = "HEADED_RECORD_FPS";
/// Env override for the ffmpeg binary (absolute path or `PATH` name).
pub const RECORD_FFMPEG_ENV: &str = "HEADED_RECORD_FFMPEG";
/// Homebrew install path the brief pins; first candidate when no override.
pub const RECORD_FFMPEG_HOMEBREW: &str = "/opt/homebrew/bin/ffmpeg";
/// Default capture cadence.
pub const DEFAULT_FPS: f64 = 2.0;
const DEFAULT_READBACK_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_FINISH_TIMEOUT: Duration = Duration::from_secs(30);
/// Fastest allowed cadence: bounds GPU readback cost and file size.
pub const MAX_FPS: f64 = 10.0;
/// Slowest allowed cadence; smaller positive values clamp here.
pub const MIN_FPS: f64 = 0.1;
/// Frames the encoder may lag before the UI thread drops instead of
/// stalling. Bounds recording memory to `8 × frame bytes`.
pub const RECORD_QUEUE: usize = 8;
/// Downscale target: the widest output width, never upscaling. Keeps the
/// default 2 fps run well under 500 MB/hour of mostly-static UI.
pub const RECORD_MAX_WIDTH: u32 = 1280;
/// Whole-window readback label for recording frames. Distinct from every
/// scenario shot label so the render pass can route the capture to the
/// recorder instead of the PNG ledger.
pub(crate) const RECORD_LABEL: &str = "__headed_record_frame";
/// Output names next to the terminal shot in the session's shot dir.
pub const RECORD_MP4_NAME: &str = "record.mp4";
pub const RECORD_SIDECAR_NAME: &str = "record.txt";
/// Settings-state sidecar next to `record.txt`: one line per state change.
pub const RECORD_SETTINGS_NAME: &str = "settings.txt";

const SETTINGS_INCOMPLETE_MARKER: &str =
    "# incomplete: one or more setting transitions were dropped from a bounded event queue";

/// Send a recorder diagnostic through the host log's category, level,
/// session sink, and redaction.
pub(crate) fn log_diagnostic(level: api::hostlog::Level, message: impl std::fmt::Display) {
    api::host_log!(api::hostlog::Category::Lifecycle, level, "{message}");
}

/// Enabled switch, cadence, and bounded deadlines, read once from the environment.
#[derive(Debug, Clone)]
pub struct HeadedRecordConfig {
    /// Recording requested by the existing environment switch.
    pub enabled: bool,
    /// Captures per second (`HEADED_RECORD_FPS`, default 2).
    pub fps: f64,
    readback_timeout: Duration,
    finish_timeout: Duration,
}

impl HeadedRecordConfig {
    /// Read the switch, cadence, and optional deadline overrides from the environment.
    pub fn from_env() -> Self {
        Self {
            enabled: parse_enabled(std::env::var(RECORD_ENV).ok().as_deref()),
            fps: parse_fps(std::env::var(RECORD_FPS_ENV).ok().as_deref()),
            readback_timeout: configured_timeout(
                std::env::var("T44_CAPTURE_READBACK_TIMEOUT_MS")
                    .ok()
                    .as_deref(),
                DEFAULT_READBACK_TIMEOUT,
            ),
            finish_timeout: configured_timeout(
                std::env::var("T44_RECORD_FINISH_TIMEOUT_MS")
                    .ok()
                    .as_deref(),
                DEFAULT_FINISH_TIMEOUT,
            ),
        }
    }

    /// Explicit fixture deadline override.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub fn with_finish_timeout(mut self, timeout: Duration) -> Self {
        self.finish_timeout = timeout;
        self
    }

    /// Explicit fixture readback timeout override.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub fn with_readback_timeout(mut self, timeout: Duration) -> Self {
        self.readback_timeout = timeout;
        self
    }

    /// Compute the readback deadline, returning `None` if it overflows.
    pub fn readback_deadline(&self, now: Instant) -> Option<Instant> {
        now.checked_add(self.readback_timeout)
    }

    fn validate_policy(&self, now: Instant) -> Result<(), RecordError> {
        for timeout in [self.readback_timeout, self.finish_timeout] {
            if timeout.is_zero() || now.checked_add(timeout).is_none() {
                return Err(RecordError::InvalidPolicy);
            }
        }
        Ok(())
    }

    /// Per-frame capture interval for the pacer.
    pub fn interval(&self) -> Duration {
        interval_for_fps(self.fps)
    }
}

fn configured_timeout(raw: Option<&str>, default: Duration) -> Duration {
    match raw {
        None => default,
        Some(raw) => raw
            .trim()
            .parse::<u64>()
            .map(Duration::from_millis)
            .unwrap_or(Duration::ZERO),
    }
}

/// `None` (unset) is off. Whitespace-tolerant; only explicit truthy words
/// enable, everything else stays off.
pub fn parse_enabled(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim)
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// Unset/empty/unparseable/non-finite/non-positive cadences fall back to
/// [`DEFAULT_FPS`]; the rest clamps to `[MIN_FPS, MAX_FPS]`.
pub fn parse_fps(raw: Option<&str>) -> f64 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_FPS;
    };
    match text.parse::<f64>() {
        Ok(fps) if fps.is_finite() && fps > 0.0 => fps.clamp(MIN_FPS, MAX_FPS),
        _ => DEFAULT_FPS,
    }
}

/// Capture interval for a cadence (pure so tests pin the pacing math).
pub fn interval_for_fps(fps: f64) -> Duration {
    Duration::from_secs_f64(1.0 / fps)
}

/// Frame pacer: first poll captures immediately (frame 0 shows the run
/// start), then one capture per interval. A long stall advances the
/// deadline from now, so the loop never bursts to catch up.
#[derive(Debug)]
pub struct RecordPacer {
    interval: Duration,
    next: Option<Instant>,
}

impl RecordPacer {
    /// Pacer for `interval` (see [`HeadedRecordConfig::interval`]).
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            next: None,
        }
    }

    /// True when a frame is due at `now` (and re-arms the deadline).
    pub fn poll(&mut self, now: Instant) -> bool {
        match self.next {
            None => {
                self.next = Some(now + self.interval);
                true
            }
            Some(next) if now >= next => {
                self.next = Some(now + self.interval);
                true
            }
            _ => false,
        }
    }
}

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
    fn as_str(&self) -> &str {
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
    readback_permit: Option<client::render::backend::ReadbackPermit>,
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
        readback_permit: Option<client::render::backend::ReadbackPermit>,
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

struct EncoderFrame {
    width: u32,
    height: u32,
    pixels: EncoderPixels,
    sidecar_line: BoundedText<4096>,
    stamp: RecordingStamp,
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

fn write_escaped_name<const N: usize>(output: &mut BoundedText<N>, name: &str) -> std::fmt::Result {
    for character in name.chars() {
        match character {
            '"' => output.write_str("\\\"")?,
            '\\' => output.write_str("\\\\")?,
            '\u{0}'..='\u{1f}' => write!(output, "\\u{:04x}", u32::from(character))?,
            other => output.write_char(other)?,
        }
    }
    Ok(())
}

fn bounded_sidecar_line(
    t_secs: f64,
    frame: u64,
    step: usize,
    total: usize,
    tick: u32,
    stamp: RecordingStamp,
    name: &str,
) -> Result<BoundedText<4096>, RecordError> {
    if name.len() > 256 {
        return Err(RecordError::MetadataTooLarge);
    }
    let mut line = BoundedText::default();
    let RecordingStamp::Window { paint_sequence } = stamp;
    write!(
        line,
        "t={t_secs:.3} frame={frame} step={step}/{total} tick={tick} \
         stamp=window:{paint_sequence} name=\""
    )
    .map_err(|_| RecordError::MetadataTooLarge)?;
    write_escaped_name(&mut line, name).map_err(|_| RecordError::MetadataTooLarge)?;
    line.write_char('"')
        .map_err(|_| RecordError::MetadataTooLarge)?;
    Ok(line)
}

fn bounded_sidecar_header(scenario: &str, fps: f64) -> Result<BoundedText<4096>, RecordError> {
    if scenario.len() > 256 {
        return Err(RecordError::MetadataTooLarge);
    }
    let mut header = BoundedText::default();
    header
        .write_str("# headed recording scenario=\"")
        .map_err(|_| RecordError::MetadataTooLarge)?;
    write_escaped_name(&mut header, scenario).map_err(|_| RecordError::MetadataTooLarge)?;
    write!(header, "\" fps={fps}\n# t=frame/fps frame=<n> step=<i>/<total> tick=<runner ticks> stamp=window:<paint sequence> name=\"<step>\"")
        .map_err(|_| RecordError::MetadataTooLarge)?;
    Ok(header)
}

/// One sidecar line: video time → scenario step + runner tick.
pub fn format_sidecar_line(
    t_secs: f64,
    frame: u64,
    step: usize,
    total: usize,
    tick: u32,
    name: &str,
) -> String {
    let mut line = String::with_capacity(name.len().saturating_add(128));
    write!(
        &mut line,
        "t={t_secs:.3} frame={frame} step={step}/{total} tick={tick} name=\""
    )
    .expect("writing a sidecar line to String cannot fail");
    for character in name.chars() {
        line.push(if character == '"' { '\'' } else { character });
    }
    line.push('"');
    line
}

/// Sidecar header: names the scenario and cadence, documents the columns.
pub fn format_sidecar_header(scenario: &str, fps: f64) -> String {
    format!(
        "# headed recording scenario={scenario} fps={fps}\n\
         # t=frame/fps frame=<n> step=<i>/<total> tick=<runner ticks> name=\"<step>\""
    )
}

/// One saved-setting state in the settings sidecar. `Pending`, `Failed`
/// and `Saved` are the states the settings owners report for a write
/// (frontend-core's preference writes and the panel's own preference
/// members). `Cleared` is reported directly by an owner that removes a
/// retained failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingState {
    /// An accepted write has not reached its terminal result.
    Pending,
    /// A write failed; the line's error column says why.
    Failed,
    /// A retained failure was cleared.
    Cleared,
    /// A write became durable.
    Saved,
}

impl SettingState {
    /// The state's word in a settings sidecar line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Cleared => "cleared",
            Self::Saved => "saved",
        }
    }
}

fn bounded_settings_line(
    t_secs: f64,
    setting: &str,
    state: SettingState,
    error: &str,
) -> Result<BoundedText<4096>, RecordError> {
    if setting.len() > 256 || error.len() > 256 {
        return Err(RecordError::MetadataTooLarge);
    }
    let error = if state == SettingState::Failed {
        error
    } else {
        ""
    };
    let mut line = BoundedText::default();
    write!(line, "t={t_secs:.3} setting=\"").map_err(|_| RecordError::MetadataTooLarge)?;
    write_escaped_name(&mut line, setting).map_err(|_| RecordError::MetadataTooLarge)?;
    write!(line, "\" state={} error=\"", state.as_str())
        .map_err(|_| RecordError::MetadataTooLarge)?;
    write_escaped_name(&mut line, error).map_err(|_| RecordError::MetadataTooLarge)?;
    line.write_char('"')
        .map_err(|_| RecordError::MetadataTooLarge)?;
    Ok(line)
}

/// Keep settings text parseable by replacing quotes and line breaks.
pub fn sanitize_settings_text(text: &str) -> String {
    text.replace('"', "'").replace(['\n', '\r'], " ")
}

/// One human-readable settings sidecar line with escaped metadata.
pub fn format_settings_line(
    t_secs: f64,
    setting: &str,
    state: SettingState,
    error: &str,
) -> String {
    let error = if state == SettingState::Failed {
        error
    } else {
        ""
    };
    format!(
        "t={t_secs:.3} setting=\"{}\" state={} error=\"{}\"",
        sanitize_settings_text(setting),
        state.as_str(),
        sanitize_settings_text(error)
    )
}

fn bounded_settings_header(scenario: &str) -> Result<BoundedText<4096>, RecordError> {
    if scenario.len() > 256 {
        return Err(RecordError::MetadataTooLarge);
    }
    let mut header = BoundedText::default();
    header
        .write_str("# headed recording settings scenario=\"")
        .map_err(|_| RecordError::MetadataTooLarge)?;
    write_escaped_name(&mut header, scenario).map_err(|_| RecordError::MetadataTooLarge)?;
    header
        .write_str(
            "\"\n# t=<seconds since armed> setting=\"<setting>\" \
             state=pending|failed|cleared|saved error=\"<error or empty>\"",
        )
        .map_err(|_| RecordError::MetadataTooLarge)?;
    Ok(header)
}

/// Settings sidecar header: names the scenario, documents the columns.
pub fn format_settings_header(scenario: &str) -> String {
    format!(
        "# headed recording settings scenario={scenario}\n\
         # t=<seconds since armed> setting=\"<setting>\" \
         state=pending|failed|cleared|saved error=\"<error or empty>\""
    )
}

#[derive(Clone, Debug)]
struct SettingEntry {
    name: BoundedText<256>,
    state: SettingState,
    error: BoundedText<256>,
}

/// Bounded last-state table for the settings sidecar.
#[derive(Debug)]
pub struct SettingsTracker {
    last: [Option<SettingEntry>; RECORD_QUEUE],
    len: usize,
}

impl Default for SettingsTracker {
    fn default() -> Self {
        Self {
            last: std::array::from_fn(|_| None),
            len: 0,
        }
    }
}

impl SettingsTracker {
    /// The lines one reported transition writes. An owner-reported
    /// `Cleared` state is written before the next state. A bounded overflow
    /// is reported rather than growing the table with recording duration.
    pub fn lines_for(
        &mut self,
        t_secs: f64,
        setting: &str,
        state: SettingState,
        error: &str,
    ) -> Result<[Option<BoundedText<4096>>; 2], RecordError> {
        let error = if state == SettingState::Failed {
            error
        } else {
            ""
        };
        if setting.len() > 256 || error.len() > 256 {
            return Err(RecordError::MetadataTooLarge);
        }
        let slot = self.last[..self.len].iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|entry| entry.name.as_str() == setting)
        });
        if let Some(index) = slot {
            let previous = self.last[index].as_ref().expect("matched slot");
            if previous.state == state && previous.error.as_str() == error {
                return Ok([None, None]);
            }
        } else if self.len == RECORD_QUEUE {
            return Err(RecordError::MetadataTooLarge);
        }
        let cleared = if state == SettingState::Cleared {
            Some(bounded_settings_line(
                t_secs,
                setting,
                SettingState::Cleared,
                "",
            )?)
        } else {
            None
        };
        let line = if state != SettingState::Cleared {
            Some(bounded_settings_line(t_secs, setting, state, error)?)
        } else {
            None
        };
        let mut name = BoundedText::default();
        name.write_str(setting)
            .map_err(|_| RecordError::MetadataTooLarge)?;
        let mut error_text = BoundedText::default();
        error_text
            .write_str(error)
            .map_err(|_| RecordError::MetadataTooLarge)?;
        let entry = SettingEntry {
            name,
            state,
            error: error_text,
        };
        if let Some(index) = slot {
            self.last[index] = Some(entry);
        } else {
            self.last[self.len] = Some(entry);
            self.len += 1;
        }
        Ok([cleared, line])
    }
}

/// One frame or settings transition in the shared bounded writer queue.
enum EncoderMessage {
    Frame(EncoderFrame),
    Setting(BoundedText<4096>),
}

#[cfg(feature = "render-diagnostics")]
static NEXT_RECORDER_DIAGNOSTIC_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "render-diagnostics")]
const NO_FINALIZATION_REQUEST: u64 = u64::MAX;

#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy)]
enum DiagnosticMessageKind {
    Frame,
    Setting,
}

#[cfg(feature = "render-diagnostics")]
impl DiagnosticMessageKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "Frame",
            Self::Setting => "Setting",
        }
    }
}

#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy)]
enum QueueSendStatus {
    Accepted,
    Full,
    Disconnected,
    LockContended,
    LockPoisoned,
    NoSender,
    WriterNotReady,
}

#[cfg(feature = "render-diagnostics")]
impl QueueSendStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Full => "full",
            Self::Disconnected => "disconnected",
            Self::LockContended => "lock_contended",
            Self::LockPoisoned => "lock_poisoned",
            Self::NoSender => "no_sender",
            Self::WriterNotReady => "writer_not_ready",
        }
    }

    fn event_kind(self) -> &'static str {
        match self {
            Self::Accepted => "send_accepted",
            Self::Full => "send_full",
            Self::Disconnected => "send_disconnected",
            Self::LockContended => "send_lock_contended",
            Self::LockPoisoned => "send_lock_poisoned",
            Self::NoSender => "send_no_sender",
            Self::WriterNotReady => "setting_writer_not_ready",
        }
    }
}

#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy)]
struct RecorderEventStamp {
    event_order: u64,
    elapsed_ns: u64,
}

#[cfg(feature = "render-diagnostics")]
struct QueueSendTicket {
    stamp: RecorderEventStamp,
    receive_sequence: Option<u64>,
    queue_occupancy: Option<usize>,
    frame_identity: Option<u64>,
}

#[cfg(feature = "render-diagnostics")]
struct JsonOptional<T>(Option<T>);

#[cfg(feature = "render-diagnostics")]
impl<T: std::fmt::Display> std::fmt::Display for JsonOptional<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(value) => write!(formatter, "{value}"),
            None => formatter.write_str("null"),
        }
    }
}

#[cfg(feature = "render-diagnostics")]
struct JsonOptionalString(Option<&'static str>);

#[cfg(feature = "render-diagnostics")]
impl std::fmt::Display for JsonOptionalString {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(value) => write!(formatter, "\"{value}\""),
            None => formatter.write_str("null"),
        }
    }
}

/// Atomic-only observations for one recorder session. The occupancy counter
/// includes in-flight send reservations so a fast receiver cannot underflow
/// it. Queue-full events come only from the channel's actual Full result.
#[cfg(feature = "render-diagnostics")]
struct RecorderDiagnostics {
    recorder_id: u64,
    started: Instant,
    event_order: AtomicU64,
    queue_capacity: usize,
    queue_occupancy: AtomicUsize,
    send_sequence: AtomicU64,
    receive_sequence: AtomicU64,
    finalization_requested_ns: AtomicU64,
}

#[cfg(feature = "render-diagnostics")]
impl RecorderDiagnostics {
    fn new(queue_capacity: usize) -> Self {
        let diagnostics = Self {
            recorder_id: NEXT_RECORDER_DIAGNOSTIC_ID
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .unwrap_or(0),
            started: Instant::now(),
            event_order: AtomicU64::new(1),
            queue_capacity,
            queue_occupancy: AtomicUsize::new(0),
            send_sequence: AtomicU64::new(0),
            receive_sequence: AtomicU64::new(0),
            finalization_requested_ns: AtomicU64::new(NO_FINALIZATION_REQUEST),
        };
        let stamp = diagnostics.next_event_stamp();
        diagnostics.emit(
            stamp,
            "recorder_started",
            Some(0),
            None,
            None,
            format_args!(""),
        );
        diagnostics
    }

    fn next_event_stamp(&self) -> RecorderEventStamp {
        let event_order = self
            .event_order
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .unwrap_or(0);
        RecorderEventStamp {
            event_order,
            elapsed_ns: self.started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
        }
    }

    fn emit(
        &self,
        stamp: RecorderEventStamp,
        kind: &'static str,
        queue_occupancy: Option<usize>,
        message_kind: Option<DiagnosticMessageKind>,
        frame_identity: Option<u64>,
        fields: std::fmt::Arguments<'_>,
    ) {
        log_diagnostic(
            api::hostlog::Level::Info,
            format_args!(
                "{{\"record\":\"event\",\"schema\":\"headed_record_diagnostics.v1\",\"recorder_id\":{},\"event_order\":{},\"elapsed_ns\":{},\"kind\":\"{}\",\"queue_occupancy\":{},\"queue_capacity\":{},\"message_kind\":{},\"frame_identity\":{}{fields}}}",
                self.recorder_id,
                stamp.event_order,
                stamp.elapsed_ns,
                kind,
                JsonOptional(queue_occupancy),
                self.queue_capacity,
                JsonOptionalString(message_kind.map(DiagnosticMessageKind::as_str)),
                JsonOptional(frame_identity),
            ),
        );
    }

    fn begin_send(&self, frame_identity: Option<u64>) -> QueueSendTicket {
        self.send_sequence.fetch_add(1, Ordering::SeqCst);
        let receive_before = self.receive_sequence.load(Ordering::SeqCst);
        let stamp = self.next_event_stamp();
        let queue_occupancy = self
            .queue_occupancy
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        let receive_after = self.receive_sequence.load(Ordering::SeqCst);
        let receive_sequence = (receive_before == receive_after
            && receive_before.is_multiple_of(2))
        .then_some(receive_before);
        QueueSendTicket {
            stamp,
            receive_sequence,
            queue_occupancy: receive_sequence.map(|_| queue_occupancy),
            frame_identity,
        }
    }

    fn finish_send(
        &self,
        ticket: QueueSendTicket,
        kind: DiagnosticMessageKind,
        status: QueueSendStatus,
    ) {
        if !matches!(status, QueueSendStatus::Accepted) {
            self.queue_occupancy.fetch_sub(1, Ordering::SeqCst);
        }
        self.send_sequence.fetch_add(1, Ordering::SeqCst);

        let queue_occupancy = match status {
            QueueSendStatus::Accepted => {
                let receive_after = self.receive_sequence.load(Ordering::SeqCst);
                ticket
                    .receive_sequence
                    .filter(|sequence| {
                        *sequence == receive_after && receive_after.is_multiple_of(2)
                    })
                    .and(ticket.queue_occupancy)
            }
            QueueSendStatus::Full => Some(self.queue_capacity),
            QueueSendStatus::Disconnected
            | QueueSendStatus::LockContended
            | QueueSendStatus::LockPoisoned
            | QueueSendStatus::NoSender
            | QueueSendStatus::WriterNotReady => None,
        };
        self.emit(
            ticket.stamp,
            status.event_kind(),
            queue_occupancy,
            Some(kind),
            ticket.frame_identity,
            format_args!(",\"status\":\"{}\"", status.as_str()),
        );
    }

    fn record_unattempted_send(
        &self,
        kind: DiagnosticMessageKind,
        status: QueueSendStatus,
        frame_identity: Option<u64>,
    ) {
        let stamp = self.next_event_stamp();
        let queue_occupancy = match status {
            QueueSendStatus::LockContended | QueueSendStatus::LockPoisoned => {
                self.queue_depth_if_stable()
            }
            QueueSendStatus::NoSender | QueueSendStatus::Disconnected => None,
            QueueSendStatus::Accepted | QueueSendStatus::Full | QueueSendStatus::WriterNotReady => {
                None
            }
        };
        self.emit(
            stamp,
            status.event_kind(),
            queue_occupancy,
            Some(kind),
            frame_identity,
            format_args!(",\"status\":\"{}\"", status.as_str()),
        );
    }

    fn begin_receive(&self) {
        self.receive_sequence.fetch_add(1, Ordering::SeqCst);
    }

    fn record_dequeued(&self, kind: DiagnosticMessageKind, frame_identity: Option<u64>) {
        self.queue_occupancy.fetch_sub(1, Ordering::SeqCst);
        let queue_occupancy = self.queue_depth_if_send_stable();
        let stamp = self.next_event_stamp();
        self.emit(
            stamp,
            "dequeued",
            queue_occupancy,
            Some(kind),
            frame_identity,
            format_args!(",\"status\":\"dequeued\""),
        );
    }

    fn finish_receive(&self) {
        self.receive_sequence.fetch_add(1, Ordering::SeqCst);
    }

    fn queue_depth_if_send_stable(&self) -> Option<usize> {
        let before = self.send_sequence.load(Ordering::SeqCst);
        if !before.is_multiple_of(2) {
            return None;
        }
        let queue_occupancy = self.queue_occupancy.load(Ordering::SeqCst);
        let after = self.send_sequence.load(Ordering::SeqCst);
        (before == after && after.is_multiple_of(2)).then_some(queue_occupancy)
    }

    fn queue_depth_if_stable(&self) -> Option<usize> {
        let send_before = self.send_sequence.load(Ordering::SeqCst);
        let receive_before = self.receive_sequence.load(Ordering::SeqCst);
        if !send_before.is_multiple_of(2) || !receive_before.is_multiple_of(2) {
            return None;
        }
        let queue_occupancy = self.queue_occupancy.load(Ordering::SeqCst);
        let receive_after = self.receive_sequence.load(Ordering::SeqCst);
        let send_after = self.send_sequence.load(Ordering::SeqCst);
        (send_before == send_after
            && receive_before == receive_after
            && send_after.is_multiple_of(2)
            && receive_after.is_multiple_of(2))
        .then_some(queue_occupancy)
    }

    fn begin_finalization_request(&self) -> RecorderEventStamp {
        let stamp = self.next_event_stamp();
        let _ = self.finalization_requested_ns.compare_exchange(
            NO_FINALIZATION_REQUEST,
            stamp.elapsed_ns,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        stamp
    }

    fn finish_finalization_request(&self, stamp: RecorderEventStamp, control_status: &'static str) {
        self.emit(
            stamp,
            "drain_requested",
            self.queue_depth_if_stable(),
            None,
            None,
            format_args!(",\"control_status\":\"{control_status}\""),
        );
    }

    fn finalization_finished(
        &self,
        status: RecordFinish,
        writer_state: &'static str,
        writer_result: &'static str,
        child_state: &'static str,
        child_exit_code: Option<i32>,
    ) {
        let stamp = self.next_event_stamp();
        let request_ns = self.finalization_requested_ns.load(Ordering::SeqCst);
        let is_drain = request_ns != NO_FINALIZATION_REQUEST;
        let queue_occupancy = (status == RecordFinish::Complete)
            .then(|| self.queue_depth_if_stable())
            .flatten()
            .filter(|queue_occupancy| *queue_occupancy == 0);
        let kind = if is_drain {
            "drain_completed"
        } else {
            "recorder_finished"
        };
        if is_drain {
            self.emit(
                stamp,
                kind,
                queue_occupancy,
                None,
                None,
                format_args!(
                    ",\"record_finish\":\"{}\",\"finish_request_elapsed_ns\":{},\"lifetime_ns\":{},\"writer_state\":\"{}\",\"writer_result\":\"{}\",\"child_state\":\"{}\",\"child_exit_code\":{}",
                    record_finish_name(status),
                    request_ns,
                    stamp.elapsed_ns.saturating_sub(request_ns),
                    writer_state,
                    writer_result,
                    child_state,
                    JsonOptional(child_exit_code)
                ),
            );
        } else {
            self.emit(
                stamp,
                kind,
                queue_occupancy,
                None,
                None,
                format_args!(
                    ",\"record_finish\":\"{}\",\"finish_request_elapsed_ns\":null,\"lifetime_ns\":null,\"writer_state\":\"{}\",\"writer_result\":\"{}\",\"child_state\":\"{}\",\"child_exit_code\":{}",
                    record_finish_name(status),
                    writer_state,
                    writer_result,
                    child_state,
                    JsonOptional(child_exit_code)
                ),
            );
        }
    }
}

#[cfg(feature = "render-diagnostics")]
fn record_finish_name(status: RecordFinish) -> &'static str {
    match status {
        RecordFinish::Idle => "Idle",
        RecordFinish::Finalizing => "Finalizing",
        RecordFinish::Complete => "Complete",
        RecordFinish::TimedOut => "TimedOut",
        RecordFinish::Failed => "Failed",
    }
}

#[cfg(feature = "render-diagnostics")]
impl EncoderMessage {
    fn diagnostic_identity(&self) -> (DiagnosticMessageKind, Option<u64>) {
        match self {
            Self::Frame(frame) => {
                let RecordingStamp::Window { paint_sequence } = frame.stamp;
                (DiagnosticMessageKind::Frame, Some(paint_sequence))
            }
            Self::Setting(_) => (DiagnosticMessageKind::Setting, None),
        }
    }
}

enum EncoderControl {
    Finish { deadline: Instant },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WriterReady {
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug)]
struct WriterFrameInfo {
    width: u32,
    height: u32,
}

/// Nonblocking UI-visible state of the recorder owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordFinish {
    Idle,
    Finalizing,
    Complete,
    TimedOut,
    Failed,
}

enum RecordFailure {
    Io(std::io::Error),
    InvalidFrame,
    InvalidMetadata,
    WriterChannelClosed,
    WriterPanicked,
}

struct RecorderPermit {
    occupied: &'static AtomicBool,
}

static RECORDER_OCCUPIED: AtomicBool = AtomicBool::new(false);

impl RecorderPermit {
    fn try_acquire() -> Result<Self, RecordError> {
        RECORDER_OCCUPIED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self {
                occupied: &RECORDER_OCCUPIED,
            })
            .map_err(|_| RecordError::RecorderBusy)
    }
}

impl Drop for RecorderPermit {
    fn drop(&mut self) {
        self.occupied.store(false, Ordering::Release);
    }
}

struct ActiveRecording {
    sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
    control: SyncSender<EncoderControl>,
    supervisor: Option<JoinHandle<()>>,
    outcome: Arc<Mutex<RecordFinish>>,
    mp4_path: Arc<PathBuf>,
    fps: f64,
    width: u32,
    height: u32,
    started: Instant,
    settings: SettingsTracker,
    settings_incomplete: Arc<AtomicBool>,
    failure: Arc<AtomicBool>,
    finish_timeout: Duration,
    queued: u64,
    dropped: u64,
    size_mismatch: u64,
    #[cfg(feature = "render-diagnostics")]
    diagnostics: Arc<RecorderDiagnostics>,
}

impl ActiveRecording {
    /// Queue one already-validated frame without waiting for the writer.
    #[cfg(not(feature = "render-diagnostics"))]
    fn push(&mut self, frame: EncoderFrame) -> bool {
        let sent = match self.sender.try_lock() {
            Ok(sender) => sender
                .as_ref()
                .is_some_and(|sender| sender.try_send(EncoderMessage::Frame(frame)).is_ok()),
            Err(_) => false,
        };
        if sent {
            self.queued = self.queued.saturating_add(1);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
        sent
    }

    /// Queue one already-validated frame and record the actual channel result.
    #[cfg(feature = "render-diagnostics")]
    fn push(&mut self, frame: EncoderFrame) -> bool {
        let RecordingStamp::Window { paint_sequence } = frame.stamp;
        let sent = match self.sender.try_lock() {
            Ok(sender) => match sender.as_ref() {
                Some(sender) => {
                    let ticket = self.diagnostics.begin_send(Some(paint_sequence));
                    match sender.try_send(EncoderMessage::Frame(frame)) {
                        Ok(()) => {
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Frame,
                                QueueSendStatus::Accepted,
                            );
                            true
                        }
                        Err(TrySendError::Full(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Frame,
                                QueueSendStatus::Full,
                            );
                            false
                        }
                        Err(TrySendError::Disconnected(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Frame,
                                QueueSendStatus::Disconnected,
                            );
                            false
                        }
                    }
                }
                None => {
                    self.diagnostics.record_unattempted_send(
                        DiagnosticMessageKind::Frame,
                        QueueSendStatus::NoSender,
                        Some(paint_sequence),
                    );
                    false
                }
            },
            Err(TryLockError::WouldBlock) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Frame,
                    QueueSendStatus::LockContended,
                    Some(paint_sequence),
                );
                false
            }
            Err(TryLockError::Poisoned(_)) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Frame,
                    QueueSendStatus::LockPoisoned,
                    Some(paint_sequence),
                );
                false
            }
        };
        if sent {
            self.queued = self.queued.saturating_add(1);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
        sent
    }

    #[cfg(not(feature = "render-diagnostics"))]
    fn push_setting(&mut self, line: BoundedText<4096>) -> bool {
        if self.width == 0 {
            self.settings_incomplete.store(true, Ordering::Release);
            return false;
        }
        let sent = match self.sender.try_lock() {
            Ok(sender) => sender
                .as_ref()
                .is_some_and(|sender| sender.try_send(EncoderMessage::Setting(line)).is_ok()),
            Err(_) => false,
        };
        if !sent {
            self.settings_incomplete.store(true, Ordering::Release);
        }
        sent
    }

    #[cfg(feature = "render-diagnostics")]
    fn push_setting(&mut self, line: BoundedText<4096>) -> bool {
        if self.width == 0 {
            self.settings_incomplete.store(true, Ordering::Release);
            self.diagnostics.record_unattempted_send(
                DiagnosticMessageKind::Setting,
                QueueSendStatus::WriterNotReady,
                None,
            );
            return false;
        }
        let sent = match self.sender.try_lock() {
            Ok(sender) => match sender.as_ref() {
                Some(sender) => {
                    let ticket = self.diagnostics.begin_send(None);
                    match sender.try_send(EncoderMessage::Setting(line)) {
                        Ok(()) => {
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Setting,
                                QueueSendStatus::Accepted,
                            );
                            true
                        }
                        Err(TrySendError::Full(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Setting,
                                QueueSendStatus::Full,
                            );
                            false
                        }
                        Err(TrySendError::Disconnected(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Setting,
                                QueueSendStatus::Disconnected,
                            );
                            false
                        }
                    }
                }
                None => {
                    self.diagnostics.record_unattempted_send(
                        DiagnosticMessageKind::Setting,
                        QueueSendStatus::NoSender,
                        None,
                    );
                    false
                }
            },
            Err(TryLockError::WouldBlock) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Setting,
                    QueueSendStatus::LockContended,
                    None,
                );
                false
            }
            Err(TryLockError::Poisoned(_)) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Setting,
                    QueueSendStatus::LockPoisoned,
                    None,
                );
                false
            }
        };
        if !sent {
            self.settings_incomplete.store(true, Ordering::Release);
        }
        sent
    }
}

struct FinalizingRecording {
    outcome: Arc<Mutex<RecordFinish>>,
    supervisor: Option<JoinHandle<()>>,
    mp4_path: Arc<PathBuf>,
    queued: u64,
    dropped: u64,
    size_mismatch: u64,
    reported: Option<RecordFinish>,
}

/// Resolve the ffmpeg binary: explicit `HEADED_RECORD_FFMPEG` override,
/// then the Homebrew path, then `PATH`.
fn ffmpeg_candidate() -> String {
    if let Ok(custom) = std::env::var(RECORD_FFMPEG_ENV) {
        if !custom.trim().is_empty() {
            return custom;
        }
    }
    if Path::new(RECORD_FFMPEG_HOMEBREW).exists() {
        return RECORD_FFMPEG_HOMEBREW.to_string();
    }
    "ffmpeg".to_string()
}

/// Opt-in headed recorder with bounded asynchronous capture and finalization.
/// Drop requests termination without joining.
pub struct HeadedRecord {
    config: HeadedRecordConfig,
    pacer: RecordPacer,
    active: Option<ActiveRecording>,
    finalizing: Option<FinalizingRecording>,
    done: bool,
}

impl HeadedRecord {
    /// Read the switch, cadence, and deadline overrides from the environment.
    pub fn from_env() -> Self {
        let config = HeadedRecordConfig::from_env();
        let interval = config.interval();
        Self {
            config,
            pacer: RecordPacer::new(interval),
            active: None,
            finalizing: None,
            done: false,
        }
    }

    /// Recording requested and neither armed nor finished.
    pub fn needs_arm(&self) -> bool {
        self.config.enabled && self.active.is_none() && self.finalizing.is_none() && !self.done
    }

    /// True while accepting frames.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Whether recording was requested and passed process activation.
    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// Deadline for a capture opportunity using configured policy.
    pub fn readback_deadline(&self, now: Instant) -> Option<Instant> {
        self.config.readback_deadline(now)
    }

    /// Keep a sleeping UI on the configured capture cadence. Finalization
    /// polls at that same cadence without waiting for the supervisor.
    pub fn next_ui_deadline(&self, now: Instant) -> Option<Instant> {
        if self.is_active() {
            Some(self.pacer.next.unwrap_or(now))
        } else if self.is_finalizing() {
            now.checked_add(self.pacer.interval)
        } else {
            None
        }
    }

    /// Give up recording for this run without arming.
    pub fn abandon(&mut self) {
        self.config.enabled = false;
        self.done = true;
    }

    /// Queue one saved-setting transition without performing file I/O.
    pub fn note_setting(&mut self, setting: &str, state: SettingState, error: &str) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let t_secs = active.started.elapsed().as_secs_f64();
        let lines = match active.settings.lines_for(t_secs, setting, state, error) {
            Ok(lines) => lines,
            Err(_) => {
                active.settings_incomplete.store(true, Ordering::Release);
                return;
            }
        };
        for line in lines.into_iter().flatten() {
            active.push_setting(line);
        }
    }

    /// True after a finish request has transferred ownership to the supervisor.
    pub fn is_finalizing(&self) -> bool {
        self.finalizing.is_some()
    }

    /// Count recorder opportunities refused before a readback was accepted.
    pub fn note_capture_drops(&mut self, count: u64) {
        if let Some(active) = self.active.as_mut() {
            active.dropped = active.dropped.saturating_add(count);
        }
    }

    pub fn note_capture_drop(&mut self) {
        self.note_capture_drops(1);
    }

    /// Mark the settings sidecar incomplete after an event queue overflow.
    pub fn note_settings_incomplete(&mut self) {
        if let Some(active) = self.active.as_ref() {
            active.settings_incomplete.store(true, Ordering::Release);
        }
    }

    /// Start the bounded writer/supervisor pair after validating metadata.
    /// No encoder or file work is performed on the UI thread.
    pub fn arm(&mut self, shot_dir: &Path, scenario: &str) -> Result<(), RecordError> {
        if !self.needs_arm() {
            return Ok(());
        }
        let result = self.arm_inner(shot_dir, scenario);
        if result.is_err() {
            self.config.enabled = false;
            self.done = true;
        }
        result
    }

    fn arm_inner(&mut self, shot_dir: &Path, scenario: &str) -> Result<(), RecordError> {
        self.config.validate_policy(Instant::now())?;
        let fps = self.config.fps;
        let header = bounded_sidecar_header(scenario, self.config.fps)?;
        let settings_header = bounded_settings_header(scenario)?;
        let mp4_path = Arc::new(checked_child_path(shot_dir, RECORD_MP4_NAME)?);
        let sidecar_path = Arc::new(checked_child_path(shot_dir, RECORD_SIDECAR_NAME)?);
        let settings_path = Arc::new(checked_child_path(shot_dir, RECORD_SETTINGS_NAME)?);
        let binary_name = ffmpeg_candidate();
        let binary = which_ffmpeg(&binary_name).ok_or(RecordError::EncoderUnavailable)?;
        let permit = RecorderPermit::try_acquire()?;
        let (frame_sender, frame_receiver) = sync_channel::<EncoderMessage>(RECORD_QUEUE);
        let (control_sender, control_receiver) = sync_channel::<EncoderControl>(1);
        #[cfg(feature = "render-diagnostics")]
        let diagnostics = Arc::new(RecorderDiagnostics::new(RECORD_QUEUE));
        #[cfg(feature = "render-diagnostics")]
        let supervisor_diagnostics = Arc::clone(&diagnostics);
        let sender = Arc::new(Mutex::new(Some(frame_sender)));
        let supervisor_sender = Arc::clone(&sender);
        let outcome = Arc::new(Mutex::new(RecordFinish::Idle));
        let supervisor_outcome = Arc::clone(&outcome);
        let settings_incomplete = Arc::new(AtomicBool::new(false));
        let supervisor_settings_incomplete = Arc::clone(&settings_incomplete);
        let failure = Arc::new(AtomicBool::new(false));
        let supervisor_failure = Arc::clone(&failure);
        let finish_timeout = self.config.finish_timeout;
        let task_mp4_path = Arc::clone(&mp4_path);
        let task_sidecar_path = sidecar_path;
        let task_settings_path = settings_path;
        let supervisor = match thread::Builder::new()
            .name("headed-record-supervisor".to_string())
            .spawn(move || {
                run_supervisor(
                    binary,
                    RecordPaths {
                        mp4_path: task_mp4_path,
                        sidecar_path: task_sidecar_path,
                        settings_path: task_settings_path,
                    },
                    RecordMeta {
                        fps,
                        header,
                        settings_header,
                    },
                    RecordChannels {
                        receiver: frame_receiver,
                        control: control_receiver,
                        sender: supervisor_sender,
                    },
                    RecordShared {
                        outcome: supervisor_outcome,
                        settings_incomplete: supervisor_settings_incomplete,
                        forced_failure: supervisor_failure,
                    },
                    #[cfg(feature = "render-diagnostics")]
                    supervisor_diagnostics,
                    permit,
                )
            }) {
            Ok(supervisor) => supervisor,
            Err(_) => {
                #[cfg(feature = "render-diagnostics")]
                diagnostics.finalization_finished(
                    RecordFinish::Failed,
                    "not_started",
                    "not_started",
                    "not_started",
                    None,
                );
                return Err(RecordError::WorkerStart);
            }
        };
        log_diagnostic(
            api::hostlog::Level::Info,
            format_args!(
                "headed record: {scenario} -> {} @ {fps} fps",
                mp4_path.display()
            ),
        );
        self.active = Some(ActiveRecording {
            sender,
            control: control_sender,
            supervisor: Some(supervisor),
            outcome,
            mp4_path,
            fps,
            width: 0,
            height: 0,
            started: Instant::now(),
            settings: SettingsTracker::default(),
            settings_incomplete,
            failure,
            finish_timeout,
            queued: 0,
            dropped: 0,
            size_mismatch: 0,
            #[cfg(feature = "render-diagnostics")]
            diagnostics,
        });
        Ok(())
    }

    /// True when a capture is due this frame (only while armed).
    pub fn is_due(&mut self, now: Instant) -> bool {
        self.is_active() && self.pacer.poll(now)
    }

    /// Move readback frames into the bounded writer queue.
    pub fn pump_frames(
        &mut self,
        frames: Vec<RecordFrame>,
        step: &StepInfo,
    ) -> Result<(), RecordError> {
        self.pump_frames_inner(frames, step)
    }

    fn pump_frames_inner(
        &mut self,
        frames: Vec<RecordFrame>,
        step: &StepInfo,
    ) -> Result<(), RecordError> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        for frame in frames {
            let Some(expected_bytes) = checked_raw_frame_bytes(frame.width, frame.height) else {
                active.size_mismatch = active.size_mismatch.saturating_add(1);
                continue;
            };
            if frame.pixels.rgba_bytes().len() != expected_bytes {
                active.size_mismatch = active.size_mismatch.saturating_add(1);
                continue;
            }
            if active.width == 0 {
                active.width = frame.width;
                active.height = frame.height;
            }
            if frame.width != active.width || frame.height != active.height {
                active.size_mismatch = active.size_mismatch.saturating_add(1);
                continue;
            }
            let frame_index = active.queued;
            let sidecar_line = match bounded_sidecar_line(
                frame_index as f64 / active.fps,
                frame_index,
                step.step,
                step.total,
                step.tick,
                frame.stamp,
                &step.name,
            ) {
                Ok(line) => line,
                Err(error) => {
                    active.failure.store(true, Ordering::Release);
                    return Err(error);
                }
            };
            active.push(EncoderFrame {
                width: frame.width,
                height: frame.height,
                pixels: frame.pixels,
                sidecar_line,
                stamp: frame.stamp,
            });
            // Only now has this raw image transferred to one of the eight
            // queue slots (or been destroyed by explicit queue refusal).
            drop(frame.readback_permit);
        }
        Ok(())
    }

    /// Request finalization without waiting on a writer, process, or disk.
    pub fn request_finish(&mut self, now: Instant) {
        if self.done {
            return;
        }
        self.done = true;
        let Some(mut active) = self.active.take() else {
            return;
        };
        // Overflow is conservatively immediate so finalization remains bounded.
        let deadline = now.checked_add(active.finish_timeout).unwrap_or(now);
        {
            let mut outcome = active
                .outcome
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *outcome == RecordFinish::Idle {
                *outcome = RecordFinish::Finalizing;
            }
        }
        #[cfg(feature = "render-diagnostics")]
        let request_stamp = active.diagnostics.begin_finalization_request();
        let control_result = active.control.try_send(EncoderControl::Finish { deadline });
        #[cfg(feature = "render-diagnostics")]
        {
            let control_status = match &control_result {
                Ok(()) => "accepted",
                Err(TrySendError::Full(_)) => "full",
                Err(TrySendError::Disconnected(_)) => "disconnected",
            };
            active
                .diagnostics
                .finish_finalization_request(request_stamp, control_status);
        }
        let _ = control_result;
        self.finalizing = Some(FinalizingRecording {
            outcome: active.outcome,
            supervisor: active.supervisor.take(),
            mp4_path: active.mp4_path,
            queued: active.queued,
            dropped: active.dropped,
            size_mismatch: active.size_mismatch,
            reported: None,
        });
    }

    /// Request supervisor shutdown; completion remains asynchronous.
    pub fn finish(&mut self) {
        self.request_finish(Instant::now());
    }

    /// Read completion state and join only after the supervisor has exited.
    pub fn poll_finish(&mut self, _now: Instant) -> RecordFinish {
        let Some(finalizing) = self.finalizing.as_mut() else {
            return RecordFinish::Idle;
        };
        let mut status = *finalizing
            .outcome
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let worker_finished = finalizing
            .supervisor
            .as_ref()
            .is_none_or(JoinHandle::is_finished);
        if !worker_finished && status != RecordFinish::TimedOut {
            status = RecordFinish::Finalizing;
        }
        if matches!(
            status,
            RecordFinish::Complete | RecordFinish::TimedOut | RecordFinish::Failed
        ) && finalizing.reported != Some(status)
        {
            let level = if status == RecordFinish::Complete {
                api::hostlog::Level::Info
            } else {
                api::hostlog::Level::Error
            };
            log_diagnostic(
                level,
                format_args!(
                    "headed record: {} ({status:?}, {} queued, {} dropped, {} resized)",
                    finalizing.mp4_path.display(),
                    finalizing.queued,
                    finalizing.dropped,
                    finalizing.size_mismatch
                ),
            );
            finalizing.reported = Some(status);
        }
        if worker_finished {
            if let Some(supervisor) = finalizing.supervisor.take() {
                if supervisor.join().is_err() && status != RecordFinish::TimedOut {
                    status = RecordFinish::Failed;
                    *finalizing
                        .outcome
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = status;
                }
            }
            self.finalizing = None;
        }
        status
    }
}

impl Drop for HeadedRecord {
    fn drop(&mut self) {
        self.request_finish(Instant::now());
    }
}

/// Probe the binary without spawning a run: absolute paths need to exist;
/// bare names must resolve on `PATH`.
fn which_ffmpeg(binary: &str) -> Option<PathBuf> {
    let path = Path::new(binary);
    if path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(binary))
            .find(|candidate| candidate.is_file())
    })
}

fn checked_child_path(directory: &Path, file: &str) -> Result<PathBuf, RecordError> {
    frontend_core::live::record_output_path(directory, file)
        .map_err(|_| RecordError::MetadataTooLarge)
}

fn checked_raw_frame_bytes(width: u32, height: u32) -> Option<usize> {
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

fn set_finish_status(outcome: &Mutex<RecordFinish>, status: RecordFinish) {
    *outcome.lock().unwrap_or_else(|error| error.into_inner()) = status;
}

#[cfg(feature = "render-diagnostics")]
fn record_finish_completion(disconnected_at: Option<Instant>) {
    if let Some(disconnected_at) = disconnected_at {
        log_diagnostic(
            api::hostlog::Level::Info,
            format_args!(
                "render timing: record_disconnect_to_completion_ns={}",
                disconnected_at.elapsed().as_nanos()
            ),
        );
    }
}

fn close_frame_sender(sender: &Mutex<Option<SyncSender<EncoderMessage>>>) {
    sender
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
}

fn spawn_ffmpeg(
    binary: &Path,
    output: &Path,
    fps: f64,
    width: u32,
    height: u32,
) -> std::io::Result<Child> {
    let size = format!("{width}x{height}");
    let fps = format!("{fps}");
    let scale = format!("scale='min({},iw)':-2", RECORD_MAX_WIDTH);
    Command::new(binary)
        .args([
            "-hide_banner",
            "-loglevel",
            "warning",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &size,
            "-framerate",
            &fps,
            "-i",
            "pipe:0",
            "-vf",
            &scale,
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(output)
        .stdin(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
}

fn write_encoder_frame(
    stdin: &mut ChildStdin,
    sidecar: &mut File,
    frame: EncoderFrame,
) -> Result<(), RecordFailure> {
    let expected =
        checked_raw_frame_bytes(frame.width, frame.height).ok_or(RecordFailure::InvalidFrame)?;
    let pixels = frame.pixels.rgba_bytes();
    if pixels.len() != expected {
        return Err(RecordFailure::InvalidFrame);
    }
    let RecordingStamp::Window { paint_sequence } = frame.stamp;
    let mut stamp = BoundedText::<32>::default();
    write!(stamp, "stamp=window:{paint_sequence}").map_err(|_| RecordFailure::InvalidMetadata)?;
    if !frame.sidecar_line.as_str().contains(stamp.as_str()) {
        return Err(RecordFailure::InvalidMetadata);
    }
    stdin.write_all(pixels).map_err(RecordFailure::Io)?;
    sidecar
        .write_all(frame.sidecar_line.as_str().as_bytes())
        .and_then(|_| sidecar.write_all(b"\n"))
        .map_err(RecordFailure::Io)
}

/// The sidecar and settings files the writer creates, and their bounded headers.
struct WriterFiles<'a> {
    sidecar_path: &'a Path,
    settings_path: &'a Path,
    header: BoundedText<4096>,
    settings_header: BoundedText<4096>,
}

fn run_writer(
    stdin_receiver: Receiver<ChildStdin>,
    receiver: Receiver<EncoderMessage>,
    first_frame_ready: SyncSender<WriterFrameInfo>,
    ready: SyncSender<WriterReady>,
    files: WriterFiles<'_>,
    settings_incomplete: &AtomicBool,
    #[cfg(feature = "render-diagnostics")] diagnostics: Arc<RecorderDiagnostics>,
) -> Result<EncoderOutcome, RecordFailure> {
    let WriterFiles {
        sidecar_path,
        settings_path,
        header,
        settings_header,
    } = files;
    let files = (|| {
        if let Some(parent) = sidecar_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(RecordFailure::Io)?;
        }
        let mut sidecar = File::create(sidecar_path).map_err(RecordFailure::Io)?;
        let mut settings = File::create(settings_path).map_err(RecordFailure::Io)?;
        sidecar
            .write_all(header.as_str().as_bytes())
            .and_then(|_| sidecar.write_all(b"\n"))
            .map_err(RecordFailure::Io)?;
        settings
            .write_all(settings_header.as_str().as_bytes())
            .and_then(|_| settings.write_all(b"\n"))
            .map_err(RecordFailure::Io)?;
        Ok::<_, RecordFailure>((sidecar, settings))
    })();
    let (mut sidecar, mut settings) = match files {
        Ok(files) => {
            if ready.send(WriterReady::Ready).is_err() {
                return Err(RecordFailure::WriterChannelClosed);
            }
            files
        }
        Err(error) => {
            let _ = ready.send(WriterReady::Failed);
            return Err(error);
        }
    };

    let mut stdin = None;
    let mut frames_written = 0u64;
    loop {
        #[cfg(feature = "render-diagnostics")]
        diagnostics.begin_receive();
        let message = receiver.recv();
        #[cfg(feature = "render-diagnostics")]
        {
            if let Ok(message) = &message {
                let (kind, frame_identity) = message.diagnostic_identity();
                diagnostics.record_dequeued(kind, frame_identity);
            }
            diagnostics.finish_receive();
        }
        let Ok(message) = message else {
            break;
        };
        match message {
            EncoderMessage::Frame(frame) => {
                if stdin.is_none() {
                    let info = WriterFrameInfo {
                        width: frame.width,
                        height: frame.height,
                    };
                    first_frame_ready
                        .send(info)
                        .map_err(|_| RecordFailure::WriterChannelClosed)?;
                    let Ok(input) = stdin_receiver.recv() else {
                        break;
                    };
                    stdin = Some(input);
                }
                write_encoder_frame(
                    stdin
                        .as_mut()
                        .expect("first frame admits the encoder stdin"),
                    &mut sidecar,
                    frame,
                )?;
                frames_written = frames_written.saturating_add(1);
            }
            EncoderMessage::Setting(line) => {
                settings
                    .write_all(line.as_str().as_bytes())
                    .and_then(|_| settings.write_all(b"\n"))
                    .map_err(RecordFailure::Io)?;
            }
        }
    }
    if settings_incomplete.load(Ordering::Acquire) {
        settings
            .write_all(SETTINGS_INCOMPLETE_MARKER.as_bytes())
            .and_then(|_| settings.write_all(b"\n"))
            .map_err(RecordFailure::Io)?;
    }
    sidecar.flush().map_err(RecordFailure::Io)?;
    settings.flush().map_err(RecordFailure::Io)?;
    drop(stdin);
    Ok(EncoderOutcome { frames_written })
}

#[derive(Debug)]
struct EncoderOutcome {
    frames_written: u64,
}

/// Output file locations the supervisor and its writer share.
struct RecordPaths {
    mp4_path: Arc<PathBuf>,
    sidecar_path: Arc<PathBuf>,
    settings_path: Arc<PathBuf>,
}

/// Encoder frame rate and the bounded sidecar and settings headers.
struct RecordMeta {
    fps: f64,
    header: BoundedText<4096>,
    settings_header: BoundedText<4096>,
}

/// The frame and control channels the supervisor drives.
struct RecordChannels {
    receiver: Receiver<EncoderMessage>,
    control: Receiver<EncoderControl>,
    sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
}

/// Outcome facts the supervisor shares with the thread that armed it.
struct RecordShared {
    outcome: Arc<Mutex<RecordFinish>>,
    settings_incomplete: Arc<AtomicBool>,
    forced_failure: Arc<AtomicBool>,
}

fn run_supervisor(
    binary: PathBuf,
    paths: RecordPaths,
    meta: RecordMeta,
    channels: RecordChannels,
    shared: RecordShared,
    #[cfg(feature = "render-diagnostics")] diagnostics: Arc<RecorderDiagnostics>,
    _permit: RecorderPermit,
) {
    let RecordPaths {
        mp4_path,
        sidecar_path,
        settings_path,
    } = paths;
    let RecordMeta {
        fps,
        header,
        settings_header,
    } = meta;
    let RecordChannels {
        receiver,
        control,
        sender,
    } = channels;
    let RecordShared {
        outcome,
        settings_incomplete,
        forced_failure,
    } = shared;
    let (ready_sender, ready_receiver) = sync_channel(1);
    let (first_frame_sender, first_frame_receiver) = sync_channel(1);
    let (stdin_sender, stdin_receiver) = sync_channel(1);
    let writer_sidecar_path = Arc::clone(&sidecar_path);
    let writer_settings_path = Arc::clone(&settings_path);
    let writer_settings_incomplete = Arc::clone(&settings_incomplete);
    #[cfg(feature = "render-diagnostics")]
    let writer_diagnostics = Arc::clone(&diagnostics);
    let writer = match thread::Builder::new()
        .name("headed-record-writer".to_string())
        .spawn(move || {
            run_writer(
                stdin_receiver,
                receiver,
                first_frame_sender,
                ready_sender,
                WriterFiles {
                    sidecar_path: &writer_sidecar_path,
                    settings_path: &writer_settings_path,
                    header,
                    settings_header,
                },
                &writer_settings_incomplete,
                #[cfg(feature = "render-diagnostics")]
                writer_diagnostics,
            )
        }) {
        Ok(writer) => writer,
        Err(error) => {
            close_frame_sender(&sender);
            log_diagnostic(
                api::hostlog::Level::Error,
                format_args!("headed record: writer spawn failed: {error}"),
            );
            set_finish_status(&outcome, RecordFinish::Failed);
            #[cfg(feature = "render-diagnostics")]
            diagnostics.finalization_finished(
                RecordFinish::Failed,
                "not_started",
                "not_started",
                "not_started",
                None,
            );
            return;
        }
    };
    let mut writer = Some(writer);

    let mut stdin_sender = Some(stdin_sender);
    let mut writer_ready = false;
    let mut frame_info = None;
    let mut deadline = None;
    let mut timed_out = false;
    let mut failed = false;
    let mut finish_received = false;
    let mut child: Option<Child> = None;
    let mut child_status: Option<ExitStatus> = None;
    let mut writer_result = None;
    #[cfg(feature = "render-diagnostics")]
    let mut disconnected_at = None;

    loop {
        if !finish_received {
            match control.try_recv() {
                Ok(EncoderControl::Finish {
                    deadline: finish_deadline,
                }) => {
                    deadline = Some(finish_deadline);
                    finish_received = true;
                    // Include disconnect work and supervisor poll granularity.
                    #[cfg(feature = "render-diagnostics")]
                    {
                        disconnected_at = Some(Instant::now());
                    }
                    close_frame_sender(&sender);
                }
                Err(TryRecvError::Disconnected) => {
                    finish_received = true;
                    #[cfg(feature = "render-diagnostics")]
                    {
                        disconnected_at = Some(Instant::now());
                    }
                    close_frame_sender(&sender);
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if !timed_out && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            timed_out = true;
            set_finish_status(&outcome, RecordFinish::TimedOut);
            close_frame_sender(&sender);
            stdin_sender.take();
            if let Some(child) = child.as_mut() {
                let _ = child.kill();
            }
        }

        if !writer_ready {
            match ready_receiver.try_recv() {
                Ok(WriterReady::Ready) => writer_ready = true,
                Ok(WriterReady::Failed) => {
                    failed = true;
                    close_frame_sender(&sender);
                    stdin_sender.take();
                    if !timed_out {
                        set_finish_status(&outcome, RecordFinish::Failed);
                    }
                }
                Err(TryRecvError::Disconnected)
                    if writer.as_ref().is_none_or(JoinHandle::is_finished) =>
                {
                    failed = true;
                    close_frame_sender(&sender);
                    stdin_sender.take();
                    if !timed_out {
                        set_finish_status(&outcome, RecordFinish::Failed);
                    }
                }
                Err(TryRecvError::Disconnected | TryRecvError::Empty) => {}
            }
        }
        if frame_info.is_none() {
            if let Ok(info) = first_frame_receiver.try_recv() {
                frame_info = Some(info);
            }
        }
        if writer_ready && frame_info.is_some() && child.is_none() && !timed_out && !failed {
            let info = frame_info.take().expect("checked first-frame metadata");
            match spawn_ffmpeg(&binary, &mp4_path, fps, info.width, info.height) {
                Ok(mut spawned_child) => {
                    let Some(stdin) = spawned_child.stdin.take() else {
                        failed = true;
                        close_frame_sender(&sender);
                        stdin_sender.take();
                        let _ = spawned_child.kill();
                        child = Some(spawned_child);
                        if !timed_out {
                            set_finish_status(&outcome, RecordFinish::Failed);
                        }
                        continue;
                    };
                    let sent = stdin_sender
                        .take()
                        .is_some_and(|sender| sender.send(stdin).is_ok());
                    if !sent {
                        failed = true;
                        close_frame_sender(&sender);
                        let _ = spawned_child.kill();
                        if !timed_out {
                            set_finish_status(&outcome, RecordFinish::Failed);
                        }
                    }
                    child = Some(spawned_child);
                }
                Err(error) => {
                    log_diagnostic(
                        api::hostlog::Level::Error,
                        format_args!("headed record: ffmpeg spawn failed: {error}"),
                    );
                    failed = true;
                    close_frame_sender(&sender);
                    stdin_sender.take();
                    if !timed_out {
                        set_finish_status(&outcome, RecordFinish::Failed);
                    }
                }
            }
        }

        if let Some(child) = child.as_mut() {
            if child_status.is_none() {
                match child.try_wait() {
                    Ok(status) => child_status = status,
                    Err(error) => {
                        if !failed && !timed_out {
                            log_diagnostic(
                                api::hostlog::Level::Error,
                                format_args!("headed record: ffmpeg status failed: {error}"),
                            );
                            set_finish_status(&outcome, RecordFinish::Failed);
                        }
                        failed = true;
                        close_frame_sender(&sender);
                        let _ = child.kill();
                    }
                }
            }
        }

        if let Some(writer) = writer.take_if(|writer| writer.is_finished()) {
            writer_result = Some(match writer.join() {
                Ok(result) => result,
                Err(_) => Err(RecordFailure::WriterPanicked),
            });
        }
        if let Some(Err(error)) = writer_result.as_ref() {
            if !timed_out {
                log_diagnostic(
                    api::hostlog::Level::Error,
                    format_args!(
                        "headed record: writer failed: {}",
                        display_record_failure(error)
                    ),
                );
                if !failed {
                    set_finish_status(&outcome, RecordFinish::Failed);
                }
            }
            failed = true;
            close_frame_sender(&sender);
            stdin_sender.take();
            if let Some(child) = child.as_mut() {
                let _ = child.kill();
            }
        }
        if let Some(status) = child_status {
            if !status.success() && !failed && !timed_out {
                set_finish_status(&outcome, RecordFinish::Failed);
                failed = true;
                close_frame_sender(&sender);
            }
        }

        if let Some(writer_result) = writer_result.as_ref() {
            if child.is_none() {
                let completed =
                    writer_result.is_ok() && !failed && !forced_failure.load(Ordering::Acquire);
                let record_finish = if timed_out {
                    RecordFinish::TimedOut
                } else if completed {
                    RecordFinish::Complete
                } else {
                    RecordFinish::Failed
                };
                if record_finish == RecordFinish::Complete {
                    #[cfg(feature = "render-diagnostics")]
                    record_finish_completion(disconnected_at);
                }
                if !timed_out {
                    set_finish_status(&outcome, record_finish);
                }
                #[cfg(feature = "render-diagnostics")]
                diagnostics.finalization_finished(
                    record_finish,
                    "exited",
                    if writer_result.is_ok() { "ok" } else { "error" },
                    "not_started",
                    None,
                );
                return;
            }
            if child_status.is_some() {
                let completed = child_status.is_some_and(|status| status.success())
                    && writer_result.is_ok()
                    && !failed
                    && !forced_failure.load(Ordering::Acquire);
                let record_finish = if timed_out {
                    RecordFinish::TimedOut
                } else if completed {
                    RecordFinish::Complete
                } else {
                    RecordFinish::Failed
                };
                if record_finish == RecordFinish::Complete {
                    #[cfg(feature = "render-diagnostics")]
                    record_finish_completion(disconnected_at);
                }
                if !timed_out {
                    set_finish_status(&outcome, record_finish);
                }
                #[cfg(feature = "render-diagnostics")]
                diagnostics.finalization_finished(
                    record_finish,
                    "exited",
                    if writer_result.is_ok() { "ok" } else { "error" },
                    "exited",
                    child_status.as_ref().and_then(|status| status.code()),
                );
                if let Ok(encoder) = writer_result {
                    log_diagnostic(
                        api::hostlog::Level::Info,
                        format_args!(
                            "headed record: encoder wrote {} frames",
                            encoder.frames_written
                        ),
                    );
                }
                return;
            }
        }
        thread::park_timeout(Duration::from_millis(10));
    }
}

fn display_record_failure(error: &RecordFailure) -> String {
    match error {
        RecordFailure::Io(error) => error.to_string(),
        RecordFailure::InvalidFrame => "invalid frame geometry".to_string(),
        RecordFailure::InvalidMetadata => "invalid sidecar stamp".to_string(),
        RecordFailure::WriterChannelClosed => "recorder writer channel closed".to_string(),
        RecordFailure::WriterPanicked => "recorder writer panicked".to_string(),
    }
}
