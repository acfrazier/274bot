//! The two text sidecars beside the mp4: `record.txt` maps video time to
//! scenario step and runner tick, `settings.txt` records one line per
//! saved-setting state change. Bounded formatting plus the settings
//! last-state tracker.

use std::fmt::Write as _;

use super::config::RECORD_QUEUE;
use super::frames::{BoundedText, RecordError, RecordingStamp};

/// Output names next to the terminal shot in the session's shot dir.
pub const RECORD_MP4_NAME: &str = "record.mp4";
pub const RECORD_SIDECAR_NAME: &str = "record.txt";
/// Settings-state sidecar next to `record.txt`: one line per state change.
pub const RECORD_SETTINGS_NAME: &str = "settings.txt";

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

/// The frame facts one sidecar line carries: video time, frame and step
/// positions, the runner tick, the origin stamp, and the step name.
pub(super) struct SidecarLineFacts<'a> {
    pub(super) t_secs: f64,
    pub(super) frame: u64,
    pub(super) step: usize,
    pub(super) total: usize,
    pub(super) tick: u32,
    pub(super) stamp: RecordingStamp,
    pub(super) name: &'a str,
}

pub(super) fn bounded_sidecar_line(
    facts: SidecarLineFacts<'_>,
) -> Result<BoundedText<4096>, RecordError> {
    let SidecarLineFacts {
        t_secs,
        frame,
        step,
        total,
        tick,
        stamp,
        name,
    } = facts;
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

pub(super) fn bounded_sidecar_header(
    scenario: &str,
    fps: f64,
) -> Result<BoundedText<4096>, RecordError> {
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

pub(super) fn bounded_settings_header(scenario: &str) -> Result<BoundedText<4096>, RecordError> {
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

/// Index of the tracked entry for `setting`, if one exists.
fn matched_setting_slot(
    last: &[Option<SettingEntry>; RECORD_QUEUE],
    len: usize,
    setting: &str,
) -> Option<usize> {
    for (index, entry) in last[..len].iter().enumerate() {
        if entry
            .as_ref()
            .is_some_and(|entry| entry.name.as_str() == setting)
        {
            return Some(index);
        }
    }
    None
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
        let slot = matched_setting_slot(&self.last, self.len, setting);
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
