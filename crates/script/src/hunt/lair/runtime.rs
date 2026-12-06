//! The Enter runtime: the gate kind and phase state, and the effect stamping
//! every Enter step emits through.

use crate::hunt::fight::Tile;
use crate::hunt::InstantTaskClock;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Undecided,
    Talk,
    Fee,
    Gateless,
    Keyed,
    Door,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Start,
    EmitStand,
    AckStand,
    AckTalk,
    Dialog,
    EmitPay,
    AckPay,
    PayLoop,
    Settle,
    AfterDelay,
    AckAct,
    Proof,
    Approach,
    AckApproach,
    YieldFalse,
    Aborted,
}

pub(super) struct EnterRuntime {
    pub(super) clock: InstantTaskClock,
    pub(super) token: u64,
    pub(super) phase: Phase,
    pub(super) kind: Kind,
    /// The walk wait the current leg polls; its ack carries it once.
    pub(super) walk_token: Option<u64>,
    pub(super) stand: Option<Tile>,
    pub(super) stand_radius: i32,
    pub(super) leg: Option<Tile>,
    pub(super) approach_cursor: i32,
    pub(super) approach_started: bool,
    pub(super) attempt: u32,
    pub(super) quiet: u32,
    pub(super) settle_i: u32,
    pub(super) chat_mark: i32,
    pub(super) coin_mark: i32,
    pub(super) proved: bool,
}

impl EnterRuntime {
    pub(super) fn new(token: u64) -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token,
            phase: Phase::Start,
            kind: Kind::Undecided,
            walk_token: None,
            stand: None,
            stand_radius: 0,
            leg: None,
            approach_cursor: 0,
            approach_started: false,
            attempt: 0,
            quiet: 0,
            settle_i: 0,
            chat_mark: 0,
            coin_mark: 0,
            proved: false,
        }
    }

    pub(super) fn emit(&self, mut v: Value) -> Value {
        v["token"] = json!(self.token);
        v
    }

    pub(super) fn yield_value(&mut self, value: bool) -> Value {
        self.phase = Phase::Start;
        self.kind = Kind::Undecided;
        self.stand = None;
        self.leg = None;
        self.approach_started = false;
        self.attempt = 0;
        self.quiet = 0;
        self.settle_i = 0;
        self.proved = false;
        self.clock.deadline = None;
        self.emit(json!({ "kind": "yield", "value": value }))
    }

    pub(super) fn aborted(&mut self, reason: &str) -> Value {
        self.phase = Phase::Aborted;
        self.emit(json!({ "kind": "aborted", "reason": reason }))
    }

    pub(super) fn log(&mut self, message: String, then: Phase) -> Value {
        self.phase = then;
        self.emit(json!({ "kind": "log", "message": message }))
    }
}
