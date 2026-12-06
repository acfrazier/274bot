//! The run a paint frame was read with: the slot's lifetime token and the
//! activation a host control yields.

use super::super::ScriptRunState;
use super::controls::PaintControl;
use crate::selection::ProfileIdentity;

/// One script run: the slot's lifetime and the run generation, which moves
/// at every Start and Stop and never at Pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunToken {
    slot: u64,
    generation: u64,
}

impl RunToken {
    pub(crate) const fn new(slot: u64, generation: u64) -> Self {
        Self { slot, generation }
    }
}

/// The run a paint frame was read with: its profile, the run the slot held
/// and that run's lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaintRun {
    pub(crate) profile: ProfileIdentity,
    pub(crate) run: Option<RunToken>,
    pub(crate) state: ScriptRunState,
}

/// A host control activation: the action shown, and the profile, run and
/// frame generation it was shown for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ControlActivation {
    pub(crate) control: PaintControl,
    pub(crate) profile: ProfileIdentity,
    pub(crate) run: RunToken,
    pub(crate) generation: u64,
}
