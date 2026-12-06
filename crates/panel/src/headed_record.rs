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

mod config;
mod diagnostics;
mod frames;
mod queue;
mod recorder;
mod sidecar;
mod supervisor;
mod writer;

pub use config::{
    interval_for_fps, parse_enabled, parse_fps, HeadedRecordConfig, RecordPacer, DEFAULT_FPS,
    MAX_FPS, MIN_FPS, RECORD_ENV, RECORD_FFMPEG_ENV, RECORD_FFMPEG_HOMEBREW, RECORD_FPS_ENV,
    RECORD_QUEUE,
};
pub use frames::{BoundedText, EncoderPixels, RecordError, RecordFrame, RecordingStamp, StepInfo};
pub use recorder::{HeadedRecord, RecordFinish};
pub use sidecar::{
    format_settings_header, format_settings_line, format_sidecar_header, format_sidecar_line,
    sanitize_settings_text, SettingState, SettingsTracker, RECORD_MP4_NAME, RECORD_SETTINGS_NAME,
    RECORD_SIDECAR_NAME,
};
pub use supervisor::RECORD_MAX_WIDTH;

pub(crate) use frames::RECORD_LABEL;

/// Send a recorder diagnostic through the host log's category, level,
/// session sink, and redaction.
pub(crate) fn log_diagnostic(level: api::hostlog::Level, message: impl std::fmt::Display) {
    api::host_log!(api::hostlog::Category::Lifecycle, level, "{message}");
}
