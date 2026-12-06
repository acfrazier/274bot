//! The Fight runtime: the freeze pair the pause/hold hooks carry, the mode
//! enums and the runtime state the mode machine steps read.

use super::observation::{FightNpc, Sighting};
use super::protect::PendingProtect;
use super::Tile;
use crate::combat::tables::CombatTables;
use crate::combat::threats::ThreatSet;
use crate::hunt::InstantTaskClock;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The pause/hold pair the freeze hooks carry, bundled so the runtime's
/// `apply_freeze` reads one named value instead of two loose bools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Freeze {
    pub(super) paused: bool,
    pub(super) held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Idle,
    Status,
    Pass,
    Eating,
    EngagingArm,
    EngagingNpc,
    EngagingSetTarget,
    WaitFed,
    Idling,
    Walking,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdleThen {
    Yield,
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitCond {
    EngageSettle,
    AtAnchor,
}

#[derive(Clone, Debug)]
pub(super) enum Ladder {
    Held,
    Walk,
}

pub(super) struct FightRuntime {
    pub(super) clock: InstantTaskClock,
    pub(super) token: u64,
    pub(super) mode: Mode,
    pub(super) pass: u32,
    pub(super) engaged: Option<i32>,
    pub(super) loot_target: Option<i32>,
    pub(super) engaged_name: String,
    pub(super) seen_at: Instant,
    pub(super) engaged_at: Instant,
    pub(super) engaged_health: i32,
    pub(super) last_hp: i32,
    pub(super) watched_anchor: Option<Tile>,
    pub(super) unattackable_since: Option<Instant>,
    pub(super) blind_since: Instant,
    pub(super) polled_at: Instant,
    pub(super) diag_at: Instant,
    pub(super) damaged_at: Instant,
    pub(super) reissues: u32,
    pub(super) skip: HashMap<i32, Instant>,
    pub(super) seen: HashMap<i32, Sighting>,
    pub(super) pending_npc: Option<FightNpc>,
    pub(super) tables: Option<Arc<CombatTables>>,
    pub(super) threats: ThreatSet,
    pub(super) pending_protect: PendingProtect,
    /// The mode's next effect, held while the protect request owns its ack.
    pub(super) deferred_effect: Option<Value>,
    pub(super) idle_then: IdleThen,
    pub(super) idle_after_sustain: bool,
    pub(super) wait_until: Option<Instant>,
    pub(super) wait_cond: WaitCond,
    pub(super) wait_after_sustain: bool,
    pub(super) walk_attempts_left: u32,
    pub(super) walk_after_walk: bool,
    pub(super) walk_after_sustain: bool,
    /// Frozen host calls (`countKill`, `log`) delivered ahead of the next
    /// effect.
    pub(super) notes: Vec<Value>,
}

impl FightRuntime {
    pub(super) fn new(token: u64, now: Instant) -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token,
            mode: Mode::Idle,
            pass: 0,
            engaged: None,
            loot_target: None,
            engaged_name: String::new(),
            seen_at: now,
            engaged_at: now,
            engaged_health: -1,
            last_hp: -1,
            watched_anchor: None,
            unattackable_since: None,
            blind_since: now,
            polled_at: now,
            diag_at: now,
            damaged_at: now,
            reissues: 0,
            skip: HashMap::new(),
            seen: HashMap::new(),
            pending_npc: None,
            tables: None,
            threats: ThreatSet::default(),
            pending_protect: PendingProtect::default(),
            deferred_effect: None,
            idle_then: IdleThen::Continue,
            idle_after_sustain: false,
            wait_until: None,
            wait_cond: WaitCond::EngageSettle,
            wait_after_sustain: false,
            walk_attempts_left: 0,
            walk_after_walk: false,
            walk_after_sustain: false,
            notes: Vec::new(),
        }
    }

    pub(super) fn now(&self) -> Instant {
        self.clock.now()
    }

    pub(super) fn apply_freeze(&mut self, freeze: Freeze) {
        let was = self.clock.frozen();
        let frozen_at = self.clock.frozen_at;
        self.clock.set_freeze(freeze.paused, freeze.held);
        if was && !self.clock.frozen() {
            if let Some(at) = frozen_at {
                let gap = Instant::now().saturating_duration_since(at);
                self.shift_instants(gap);
            }
        }
    }

    pub(super) fn shift_instants(&mut self, gap: Duration) {
        self.seen_at += gap;
        self.engaged_at += gap;
        self.damaged_at += gap;
        self.blind_since += gap;
        self.polled_at += gap;
        self.diag_at += gap;
        if let Some(t) = self.unattackable_since.as_mut() {
            *t += gap;
        }
        if let Some(t) = self.wait_until.as_mut() {
            *t += gap;
        }
        for t in self.skip.values_mut() {
            *t += gap;
        }
        for s in self.seen.values_mut() {
            s.since += gap;
            s.at += gap;
        }
    }

    pub(super) fn emit(&mut self, mut v: Value) -> Value {
        v["token"] = json!(self.token);
        if !self.notes.is_empty() {
            v["notes"] = Value::Array(std::mem::take(&mut self.notes));
        }
        v
    }

    pub(super) fn yield_now(&mut self) -> Value {
        self.mode = Mode::Idle;
        self.emit(json!({ "kind": "yield" }))
    }

    pub(super) fn aborted(&mut self, reason: &str) -> Value {
        self.mode = Mode::Aborted;
        self.emit(json!({ "kind": "aborted", "reason": reason }))
    }

    pub(super) fn interrupt_watch(&mut self) {
        self.last_hp = -1;
        self.watched_anchor = None;
        self.unattackable_since = None;
        self.blind_since = self.now();
    }

    pub(super) fn clear_target(&mut self) {
        self.engaged = None;
        self.unattackable_since = None;
        self.reissues = 0;
        self.engaged_health = -1;
    }

    pub(super) fn reset_task(&mut self) {
        self.clear_target();
        self.loot_target = None;
        self.interrupt_watch();
    }

    pub(super) fn set_target(&mut self, idx: i32) {
        if self.engaged != Some(idx) {
            self.damaged_at = self.now();
            self.unattackable_since = None;
        }
        self.engaged = Some(idx);
        self.loot_target = Some(idx);
        self.seen_at = self.now();
    }

    pub(super) fn skip_due(&self, index: i32) -> bool {
        self.skip
            .get(&index)
            .is_some_and(|until| self.now() < *until)
    }
}
