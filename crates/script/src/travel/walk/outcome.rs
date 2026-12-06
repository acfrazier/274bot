//! The walk executor's outcome record and the frozen walk status it reports.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkExecutorOutcome {
    Arrived,
    Closest,
    Blocked,
    Budget,
    Interrupted,
    Failed,
    Unreachable,
}

impl WalkExecutorOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Arrived => "arrived",
            Self::Closest => "closest",
            Self::Blocked => "blocked",
            Self::Budget => "budget",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Unreachable => "unreachable",
        }
    }
}

/// Frozen `WalkExecutor.lastOutcome`.
pub fn last_outcome() -> Option<&'static str> {
    LAST_OUTCOME.with(|outcome| outcome.get().map(WalkExecutorOutcome::as_str))
}

pub fn set_last_outcome(outcome: Option<WalkExecutorOutcome>) {
    LAST_OUTCOME.with(|last| last.set(outcome));
}

pub fn reset_executor_status() {
    set_last_outcome(None);
}

/// How one baked walk step ended, as [`outcome_for_walk`] reads it.
pub struct WalkStop {
    /// The step's own result.
    pub result: bool,
    /// The walk was blocked by a wall or door on its way.
    pub blocked: bool,
    /// The walk found no path to its destination.
    pub no_path: bool,
}

pub fn outcome_for_walk(
    stop: WalkStop,
    dest: WorldTile,
    radius: i32,
    host: &dyn Host,
) -> WalkExecutorOutcome {
    if stop.blocked {
        WalkExecutorOutcome::Blocked
    } else if !stop.result {
        if stop.no_path {
            WalkExecutorOutcome::Unreachable
        } else {
            WalkExecutorOutcome::Failed
        }
    } else if host.arrived(dest, radius) {
        WalkExecutorOutcome::Arrived
    } else {
        WalkExecutorOutcome::Closest
    }
}
