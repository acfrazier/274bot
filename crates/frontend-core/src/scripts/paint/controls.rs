//! The host lifecycle controls a helper-generated paint frame advertises:
//! their meaning, the fixed button ids, and the run/activation tokens the
//! command seam checks a click against.

use crate::command::{RunCommand, ScriptsCommand};
use script::paint::{is_reserved_host_control_id, HostControl, ScriptPaint, ScriptPaintButton};

use super::super::ScriptRunState;
use crate::command::OperatorCommand;

/// A host lifecycle control on a helper-generated paint: what activating
/// it does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaintControl {
    /// Pause the run.
    Pause,
    /// Resume the paused run.
    Resume,
    /// Stop the run.
    Stop,
}

impl PaintControl {
    /// The button label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Stop => "Stop",
        }
    }

    /// Whether the control acts on a run in `state`: Pause while starting
    /// or running, Resume while paused, Stop while starting, running or
    /// paused. The lifecycle decides, never a native status phase, so a
    /// running card whose status reads Blocked keeps both controls and an
    /// idle slot with a terminal Blocked detail has none.
    pub const fn applies(self, state: ScriptRunState) -> bool {
        match self {
            Self::Pause => matches!(state, ScriptRunState::Starting | ScriptRunState::Running),
            Self::Resume => matches!(state, ScriptRunState::Paused),
            Self::Stop => matches!(
                state,
                ScriptRunState::Starting | ScriptRunState::Running | ScriptRunState::Paused
            ),
        }
    }

    /// The existing row the control issues.
    pub(crate) const fn command(self) -> OperatorCommand {
        match self {
            Self::Pause => OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PauseScript)),
            Self::Resume => OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::ResumeScript)),
            Self::Stop => OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StopScript)),
        }
    }
}

/// The fixed role a host-control button names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlRole {
    PauseResume,
    Stop,
}

impl ControlRole {
    pub(crate) fn of(button: &ScriptPaintButton) -> Option<Self> {
        match button.host_control? {
            HostControl::PauseResume => Some(Self::PauseResume),
            HostControl::Stop => Some(Self::Stop),
        }
    }

    /// The action the role shows for a run in `state`.
    pub(crate) const fn control(self, state: ScriptRunState) -> PaintControl {
        match (self, state) {
            (Self::PauseResume, ScriptRunState::Paused) => PaintControl::Resume,
            (Self::PauseResume, _) => PaintControl::Pause,
            (Self::Stop, _) => PaintControl::Stop,
        }
    }

    const fn shows(self, control: PaintControl) -> bool {
        matches!(
            (self, control),
            (
                Self::PauseResume,
                PaintControl::Pause | PaintControl::Resume
            ) | (Self::Stop, PaintControl::Stop)
        )
    }
}

/// Whether `id` is a reserved host-control widget key (never a script click).
pub(crate) fn is_host_control(id: &str) -> bool {
    is_reserved_host_control_id(id)
}

/// Whether `paint` advertises `control`'s role.
pub(crate) fn advertises_control(paint: &ScriptPaint, control: PaintControl) -> bool {
    paint
        .buttons
        .iter()
        .any(|button| button_advertises(button, control))
}

/// Whether one button advertises `control`'s role.
fn button_advertises(button: &ScriptPaintButton, control: PaintControl) -> bool {
    ControlRole::of(button).is_some_and(|role| role.shows(control))
}

/// Whether `paint` advertises any host control (only then does a read
/// capture the run).
pub(crate) fn advertises_any_control(paint: &ScriptPaint) -> bool {
    paint
        .buttons
        .iter()
        .any(|button| ControlRole::of(button).is_some())
}
