//! Script-advertised paint frames and typed host lifecycle controls.

/// Host-owned lifecycle control advertised on a paint button.
///
/// Front ends own the displayed label and dispatched command; clicking a host
/// control never enters the script's click mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostControl {
    PauseResume,
    Stop,
}

impl HostControl {
    /// Canonical native widget key for this host control.
    pub const fn widget_id(self) -> &'static str {
        match self {
            Self::PauseResume => "host.pause",
            Self::Stop => "host.stop",
        }
    }

    /// Default label advertised before the front end binds run state.
    pub const fn default_label(self) -> &'static str {
        match self {
            Self::PauseResume => "Pause",
            Self::Stop => "Stop",
        }
    }
}

/// Whether `id` names one of the reserved native host-control widget keys.
pub fn is_reserved_host_control_id(id: &str) -> bool {
    matches!(id, "host.pause" | "host.stop")
}

/// The two standard host controls (Pause/Resume then Stop) as typed paint
/// buttons for native cards.
pub fn host_control_buttons() -> Vec<ScriptPaintButton> {
    vec![
        ScriptPaintButton::host_control(HostControl::PauseResume),
        ScriptPaintButton::host_control(HostControl::Stop),
    ]
}

/// One advertised paint button: either a script-local one-shot click token or
/// a typed [`HostControl`] intercepted by the front end.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ScriptPaintButton {
    pub id: String,
    pub label: String,
    #[serde(skip)]
    pub host_control: Option<HostControl>,
}

impl ScriptPaintButton {
    /// Construct a script-local clickable paint button.
    pub fn script(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            host_control: None,
        }
    }

    /// Construct a typed host-owned lifecycle control button.
    pub fn host_control(control: HostControl) -> Self {
        Self {
            id: control.widget_id().to_string(),
            label: control.default_label().to_string(),
            host_control: Some(control),
        }
    }
}

/// Advertised strip, rail, or tabs band on a recorded paint frame.
/// `selected` is the stored name if it is still in `names`, else the
/// first advertised name. `status` / `brand` are strip-only.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
pub struct PaintChromeBand {
    pub id: String,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub selected: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub brand: Option<String>,
}

/// One recorded paint frame: the title, accent colour, rows (gap rows are
/// empty lines), optional buttons (script-local or typed host controls),
/// optional canvas ops, and optional advertised chrome.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
pub struct ScriptPaint {
    pub title: Option<String>,
    pub accent: Option<String>,
    pub lines: Vec<String>,
    #[serde(default)]
    pub buttons: Vec<ScriptPaintButton>,
    #[serde(default)]
    pub canvas: Vec<crate::canvas::CanvasOp>,
    /// Host-owned rendered-frame generation; stamped when forwarded so a stale
    /// overlay cannot target a later script that advertises the same id.
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub strip: Option<PaintChromeBand>,
    #[serde(default)]
    pub rail: Option<PaintChromeBand>,
    #[serde(default)]
    pub footer: Option<String>,
    #[serde(default)]
    pub tabs: Vec<PaintChromeBand>,
}

#[cfg(test)]
#[path = "paint_tests.rs"]
mod tests;
