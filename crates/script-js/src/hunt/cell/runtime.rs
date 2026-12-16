//! The Cell runtime: the phase state, the walk and leave contexts, and the
//! effect stamping every Cell step emits through.

use crate::hunt::fight::Tile;
use crate::hunt::InstantTaskClock;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Decide,
    AckLeaveLair,
    AckKey,
    AckWalk,
    AfterDelay,
    AckUnlock,
    AckVelrakWalk,
    AckTalk,
    Dialog,
    AckHandoff,
    AckOpen,
    Done,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WalkPurpose {
    DoorNear,
    DoorExact,
    LeaveExact,
    LeaveNear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AfterDelay {
    Unlock,
    VelrakFind,
    LeaveOpen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LeaveContext {
    Pump,
    Attempt,
    Only,
    /// The attempts are spent: back out to the corridor, then `false`
    /// (frozen `fetchFromVelrak` always ends with `leaveCell`).
    Spent,
}

pub(super) struct CellRuntime {
    pub(super) clock: InstantTaskClock,
    pub(super) token: u64,
    pub(super) phase: Phase,
    pub(super) attempts: u32,
    pub(super) attempt_open: bool,
    pub(super) entered_retry: bool,
    pub(super) lair_left: bool,
    pub(super) failing: bool,
    pub(super) walk_purpose: WalkPurpose,
    pub(super) walk_dest: Option<Tile>,
    pub(super) walk_token: Option<u64>,
    pub(super) leave_context: LeaveContext,
    pub(super) after_delay: AfterDelay,
    pub(super) velrak_reclick: u32,
    pub(super) dialog_steps: u32,
    /// Ticks to wait after the click this dialogue step just sent.
    pub(super) dialog_pause: u32,
    /// Ticks the dialogue has been closed since the last page.
    pub(super) dialog_gap: u32,
    pub(super) click_acked: bool,
    /// The last wait tick pumped the sustain hook (frozen `waitFed`).
    pub(super) saw_sustain: bool,
    /// Frozen status and log lines, delivered ahead of the next effect.
    pub(super) notes: Vec<Value>,
    pub(super) yielded: Option<bool>,
}

impl CellRuntime {
    pub(super) fn new(token: u64) -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token,
            phase: Phase::Decide,
            attempts: 0,
            attempt_open: false,
            entered_retry: false,
            lair_left: false,
            failing: false,
            walk_purpose: WalkPurpose::DoorNear,
            walk_dest: None,
            walk_token: None,
            leave_context: LeaveContext::Pump,
            after_delay: AfterDelay::Unlock,
            velrak_reclick: 0,
            dialog_steps: 0,
            dialog_pause: 0,
            dialog_gap: 0,
            click_acked: false,
            saw_sustain: false,
            notes: Vec::new(),
            yielded: None,
        }
    }

    notes_effect_emit!();

    pub(super) fn log(&mut self, message: &str) {
        self.notes
            .push(json!({ "kind": "log", "message": message }));
    }

    pub(super) fn status(&mut self, message: &str) {
        self.notes
            .push(json!({ "kind": "status", "message": message }));
    }

    /// One fed wait tick: the sustain hook, then a tick.
    pub(super) fn poll(&mut self) -> Value {
        if !self.saw_sustain {
            self.saw_sustain = true;
            return self.emit(json!({ "kind": "sustain" }));
        }
        self.saw_sustain = false;
        self.emit(json!({ "kind": "delay-ticks", "n": 1 }))
    }

    notes_effect_yield!();
    notes_effect_abort!();
}
