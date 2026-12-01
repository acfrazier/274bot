//! Wording of the Fleet window's run-progress columns, shared by both front
//! ends: runtime, time since the last progress, and levels gained. The data
//! is a [`RunProgress`], read from the core per visible row.

use std::fmt::Write as _;
use std::time::Duration;

/// A short span: `45s`, `12m`, `3h05m`, `2d04h`.
pub fn span_label(span: Duration) -> String {
    let secs = span.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h{:02}m", secs / 3600, secs % 3600 / 60)
    } else {
        format!("{}d{:02}h", secs / 86_400, secs % 86_400 / 3600)
    }
}

/// One bot's run progress: runtime, the watchdog's gameplay clock, and the
/// levels gained per skill.
#[derive(Debug)]
pub struct RunProgress(script::ScriptProgress);

impl RunProgress {
    pub(crate) fn new(progress: script::ScriptProgress) -> Self {
        Self(progress)
    }
}

/// `—` for a bot with no armed run or a frozen clock.
pub const NONE: &str = "\u{2014}";

/// Runtime cell: time since the run's Start.
pub fn runtime_label(progress: Option<&RunProgress>) -> String {
    progress.map_or_else(|| NONE.to_string(), |p| span_label(p.0.running_for))
}

/// Time-since-progress cell: the watchdog's gameplay clock. Absent while
/// paused, out of game, or when nothing runs.
pub fn idle_label(progress: Option<&RunProgress>) -> String {
    progress
        .and_then(|p| p.0.idle_for)
        .map_or_else(|| NONE.to_string(), span_label)
}

/// Levels-gained cell: the total, `+3`.
pub fn levels_label(progress: Option<&RunProgress>) -> String {
    progress.map_or_else(|| NONE.to_string(), |p| format!("+{}", p.0.levels_gained()))
}

/// The per-skill breakdown behind [`levels_label`], `mining +2, fishing +1`
/// (empty when nothing was gained).
pub fn levels_detail(progress: &RunProgress) -> String {
    let mut text = String::new();
    for (slot, gained) in progress.0.gained.iter().enumerate() {
        if *gained == 0 {
            continue;
        }
        if !text.is_empty() {
            text.push_str(", ");
        }
        let _ = write!(text, "{} +{gained}", api::snapshot::stat_name(slot));
    }
    text
}
