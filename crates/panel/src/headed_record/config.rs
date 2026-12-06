//! Environment-driven recording configuration: the enabled switch, the
//! capture cadence, the bounded deadlines, and the frame pacer.

use std::time::{Duration, Instant};

use super::frames::RecordError;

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
pub(super) const DEFAULT_READBACK_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const DEFAULT_FINISH_TIMEOUT: Duration = Duration::from_secs(30);
/// Fastest allowed cadence: bounds GPU readback cost and file size.
pub const MAX_FPS: f64 = 10.0;
/// Slowest allowed cadence; smaller positive values clamp here.
pub const MIN_FPS: f64 = 0.1;
/// Frames the encoder may lag before the UI thread drops instead of
/// stalling. Bounds recording memory to `8 × frame bytes`.
pub const RECORD_QUEUE: usize = 8;

/// Enabled switch, cadence, and bounded deadlines, read once from the environment.
#[derive(Debug, Clone)]
pub struct HeadedRecordConfig {
    /// Recording requested by the existing environment switch.
    pub enabled: bool,
    /// Captures per second (`HEADED_RECORD_FPS`, default 2).
    pub fps: f64,
    readback_timeout: Duration,
    pub(super) finish_timeout: Duration,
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

    pub(super) fn validate_policy(&self, now: Instant) -> Result<(), RecordError> {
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
    pub(super) interval: Duration,
    pub(super) next: Option<Instant>,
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
