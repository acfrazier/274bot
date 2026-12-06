use super::plan::Plan;
use crate::hunt::fight::Tile;
use crate::hunt::InstantTaskClock;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Decide,
    AckLeave,
    AckWalk,
    AckOpen,
    Work,
    WaitOp,
    WaitHeal,
    AckLog,
    AckPick,
    AckPark,
    AckCount,
    AckRestock,
    Done,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Pick,
    Deposit,
    SlotFree,
    Food,
    Key,
    Gear,
    Coins,
    Style,
    Escape,
    Flasks,
    Wear,
    Heal,
    Topup,
    Close,
    Count,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OpKind {
    Deposit,
    SlotFree,
    Withdraw,
    WithdrawX,
    Wear,
    CloseWear,
    CloseHeal,
    CloseFinal,
}

#[derive(Clone, Debug)]
pub(super) struct Pending {
    pub(super) kind: OpKind,
    pub(super) name: String,
    pub(super) id: i32,
    pub(super) fail_trip: bool,
    pub(super) before_inv: i32,
    pub(super) before_bank: i32,
    pub(super) before_side: i32,
    pub(super) before_hp: i32,
    pub(super) seq: u64,
    pub(super) x_seq: u64,
    pub(super) generation: u64,
}

/// One supply being withdrawn: frozen `withdrawTo` logs how many arrived.
#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) name: String,
    /// Held when its withdraws began.
    pub(super) start: i32,
    /// Held before the last withdraw (a withdraw that moved nothing ends it).
    pub(super) last: i32,
    pub(super) target: i32,
}

pub(super) struct BankRuntime {
    pub(super) clock: InstantTaskClock,
    pub(super) token: u64,
    pub(super) phase: Phase,
    pub(super) stage: Stage,
    pub(super) left: bool,
    pub(super) plan: Option<Plan>,
    pub(super) walk_token: Option<u64>,
    pub(super) walk_dest: Option<Tile>,
    pub(super) open_acked: bool,
    pub(super) topup_open: bool,
    pub(super) in_topup: bool,
    pub(super) click_acked: bool,
    pub(super) pending: Option<Pending>,
    /// The deposit stage's selected bank-side rows: name and exact item id.
    pub(super) deposit_rows: Vec<(String, i32)>,
    pub(super) deposit_i: usize,
    pub(super) deposits_ready: bool,
    pub(super) slot_free_done: bool,
    pub(super) food_done: bool,
    pub(super) food_rounds: u32,
    pub(super) food_warned: bool,
    pub(super) key_done: bool,
    pub(super) gear_names: Vec<String>,
    pub(super) gear_i: usize,
    pub(super) gear_ready: bool,
    pub(super) coins_done: bool,
    pub(super) style_i: usize,
    pub(super) style_ready: bool,
    pub(super) escape_i: usize,
    pub(super) escape_ready: bool,
    pub(super) flask_i: usize,
    pub(super) flask_ready: bool,
    pub(super) wear_names: Vec<String>,
    pub(super) wear_i: usize,
    pub(super) wear_ready: bool,
    pub(super) wear_owed: Vec<String>,
    pub(super) wear_refused: Vec<String>,
    pub(super) shield_wear_refused: bool,
    pub(super) heal_done: bool,
    pub(super) heal_attempts: u32,
    pub(super) heal_misses: u32,
    pub(super) heal_ticks: u32,
    pub(super) bite_landed: bool,
    pub(super) topup_done: bool,
    pub(super) counted: bool,
    pub(super) yielded: Option<bool>,
    pub(super) eat_name: String,
    pub(super) eat_id: i32,
    /// Frozen status and log lines, delivered ahead of the next effect.
    pub(super) notes: Vec<Value>,
    /// The supply whose withdraws are in flight, for its `withdrew …` line.
    pub(super) item: Option<Item>,
    pub(super) food_announced: bool,
    pub(super) style_announced: bool,
    pub(super) style_checked: bool,
    pub(super) escape_checked: bool,
    pub(super) heal_from: Option<i32>,
}

impl BankRuntime {
    pub(super) fn new(token: u64) -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token,
            phase: Phase::Decide,
            stage: Stage::Pick,
            left: false,
            plan: None,
            walk_token: None,
            walk_dest: None,
            open_acked: false,
            topup_open: false,
            in_topup: false,
            click_acked: false,
            pending: None,
            deposit_rows: Vec::new(),
            deposit_i: 0,
            deposits_ready: false,
            slot_free_done: false,
            food_done: false,
            food_rounds: 0,
            food_warned: false,
            key_done: false,
            gear_names: Vec::new(),
            gear_i: 0,
            gear_ready: false,
            coins_done: false,
            style_i: 0,
            style_ready: false,
            escape_i: 0,
            escape_ready: false,
            flask_i: 0,
            flask_ready: false,
            wear_names: Vec::new(),
            wear_i: 0,
            wear_ready: false,
            wear_owed: Vec::new(),
            wear_refused: Vec::new(),
            shield_wear_refused: false,
            heal_done: false,
            heal_attempts: 0,
            heal_misses: 0,
            heal_ticks: 0,
            bite_landed: false,
            topup_done: false,
            counted: false,
            yielded: None,
            eat_name: String::new(),
            eat_id: 0,
            notes: Vec::new(),
            item: None,
            food_announced: false,
            style_announced: false,
            style_checked: false,
            escape_checked: false,
            heal_from: None,
        }
    }

    pub(super) fn emit(&mut self, mut v: Value) -> Value {
        v["token"] = json!(self.token);
        if !self.notes.is_empty() {
            v["notes"] = Value::Array(std::mem::take(&mut self.notes));
        }
        v
    }

    pub(super) fn log(&mut self, message: String) {
        self.notes
            .push(json!({ "kind": "log", "message": message }));
    }

    pub(super) fn status(&mut self, message: String) {
        self.notes
            .push(json!({ "kind": "status", "message": message }));
    }

    pub(super) fn yield_value(&mut self, value: bool) -> Value {
        self.phase = Phase::Done;
        self.yielded = Some(value);
        self.clock.deadline = None;
        self.emit(json!({ "kind": "yield", "value": value }))
    }

    pub(super) fn aborted(&mut self, reason: &str) -> Value {
        self.phase = Phase::Aborted;
        self.clock.deadline = None;
        self.emit(json!({ "kind": "aborted", "reason": reason }))
    }
}
