//! Slot-owned retained memory that outlives action and card drops.

use super::*;

/// Slot-owned lazy recovery cells; clue retention lives outside action/card drops.
#[derive(Default)]
pub struct RetainedMemory {
    pub(super) clue: crate::clue::ClueRecovery,
    pub(super) gather: crate::gatherer::GatherRetained,
    pub(super) quester: crate::quester::QuesterRetained,
    pub(super) sherlock: SherlockRetained,
    pub(super) walk_handover: Option<Box<RetainedWalkHandover>>,
}

pub(super) struct RetainedWalkHandover {
    pub(super) run: RunKey,
    pub(super) handover: WalkHandover,
}

/// Watchdog-retained death state; active clue tokens and action ownership stay card-local.
#[derive(Default)]
pub struct SherlockRetained {
    pub(super) death_seq: Option<i32>,
    pub(super) death_pending: bool,
}

impl SherlockRetained {
    pub fn death_seq(&self) -> Option<i32> {
        self.death_seq
    }

    pub fn set_death_seq(&mut self, death_seq: Option<i32>) {
        self.death_seq = death_seq;
    }

    pub fn death_pending(&self) -> bool {
        self.death_pending
    }

    pub fn set_death_pending(&mut self, death_pending: bool) {
        self.death_pending = death_pending;
    }
}

impl RetainedMemory {
    pub fn clue(&mut self) -> &mut crate::clue::ClueRecovery {
        &mut self.clue
    }

    pub fn gather(&mut self) -> &mut crate::gatherer::GatherRetained {
        &mut self.gather
    }

    pub fn quester(&mut self) -> &mut crate::quester::QuesterRetained {
        &mut self.quester
    }

    pub fn sherlock(&mut self) -> &mut SherlockRetained {
        &mut self.sherlock
    }

    /// Reserve a one-shot factory input for this exact compiled run.
    pub fn set_walk_handover(
        &mut self,
        run: RunKey,
        handover: WalkHandover,
    ) -> Result<(), StartError> {
        if self.walk_handover.is_some() {
            return Err(StartError::Busy);
        }
        self.walk_handover = Some(Box::new(RetainedWalkHandover { run, handover }));
        Ok(())
    }

    /// A stale preparation cannot consume a newer run's input.
    /// The start owner also takes this value when preparation is cancelled.
    pub fn take_walk_handover(&mut self, run: RunKey) -> Option<WalkHandover> {
        if self.walk_handover.as_ref()?.run != run {
            return None;
        }
        self.walk_handover.take().map(|pending| pending.handover)
    }
}

