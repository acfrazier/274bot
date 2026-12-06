//! Native bank opening and bank selection for I-family seat requests.
//!
//! This owner keeps the frozen access order while reading only the current
//! native snapshot and sending effects through the slot's real action context.

mod access;
mod banking;
mod banking_choose;
mod booth;
mod dialog;
mod dispatch;
mod loc;
mod log;
mod nearby;
mod npc_open;
mod object;
mod scene;
mod selector;
mod timing;

use self::access::AccessOpen;
use self::banking::BankingOpen;
use self::booth::BoothOpen;
use self::log::LogCall;
use self::npc_open::NpcOpen;
use self::object::ObjectOpen;
use self::selector::SelectorCore;
use crate::bank::compat::WALK_BOUND_MS;
use crate::bank::ops;
use crate::bank::request::{BankSeatArgs, BankSeatNpcAccess, BankSeatObjectAccess};
use crate::bank::seat_transfer::TransferHooks;
use crate::native::{
    ActionContext, ActionError, PrereqAllow, WalkAllow, WalkAttempt, WalkBit, WalkEnd, WalkOptions,
    WalkReceipt, WalkRecovery, WalkRequest,
};
use crate::native_bank::{
    nearest_eligible_bank as select_nearest_eligible_bank, BankPickOutcome, BankSelector, PickKind,
    Select, SelectArgs, SelectedBank,
};
use api::named_banks::{BankPreferences, NamedBank, NamedBankFacts};
use api::snapshot::{LocView, WorldTile};
use nav_planner::contract::ArrivalKind;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;
const READY_TIMEOUT_MS: u64 = 4_000;
const NEAR_WALK_TIMEOUT_MS: u64 = 15_000;
const WORLD_WALK_TIMEOUT_MS: u64 = 120_000;
const OPENER_INTERACT_TIMEOUT_MS: u64 = 8_000;
const OBJECT_INTERACT_TIMEOUT_MS: u64 = 8_000;
const ADJACENT_INTERACT_TIMEOUT_MS: u64 = 4_000;
const DIALOG_OPEN_TIMEOUT_MS: u64 = 4_000;

/// The request and immutable content facts needed by the opening owner.
#[derive(Clone)]
pub struct OpeningArgs {
    pub request: BankSeatArgs,
    pub facts: Arc<NamedBankFacts>,
    pub preferences: BankPreferences,
    pub hooks: Arc<Mutex<TransferHooks>>,
    pub(crate) selection_refused: bool,
}

impl OpeningArgs {
    pub(crate) fn after_prerequisite_refusal(mut self) -> Self {
        self.selection_refused = true;
        self
    }
}

/// Result returned by low-level opening and selection operations.
#[derive(Debug, Clone)]
pub enum OpeningValue {
    Bool(bool),
    Selected {
        bank: Option<NamedBank>,
        selected: SelectedBank,
    },
}

/// One native owner for every I-family bank-opening operation.
pub struct Opening {
    core: Core,
    facts: Arc<NamedBankFacts>,
    hooks: Arc<Mutex<TransferHooks>>,
    log: LogCall,
    log_enabled: bool,
}

#[expect(
    clippy::large_enum_variant,
    reason = "the bounded bank row keeps its opening phases inline instead of allocating a nested box per opening"
)]
enum Core {
    Immediate(OpeningValue),
    Booth(BoothOpen),
    Object(ObjectOpen),
    Npc(NpcOpen),
    Access(AccessOpen),
    Banking(BankingOpen),
    Select(SelectorCore),
}

/// Next step of an opening phase machine: keep looping, wait for the host, or finish.
pub(super) enum Flow {
    Again,
    Wait,
    Done(Result<bool, ActionError>),
}
