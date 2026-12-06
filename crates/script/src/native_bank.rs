//! Snapshot-driven bank core shared by compiled cards.
//!
//! Selection owns immutable [`NamedBankFacts`] explicitly. Operations never
//! trust dispatch receipts as transfers: every withdraw/deposit settles from a
//! newer inventory observation in the same bank session. Click choice,
//! completion and deposit settlement are the shared [`crate::bank::ops`]
//! kernel.

mod deadline;
mod facts;
mod machine;
mod pick;
mod request;
mod service;
mod stand;
mod wrappers;

pub use facts::{air_distance_squared, bank_value, nearest_eligible_bank, BankSelector};
pub use machine::BankMachine;
pub(crate) use pick::bank_pick_refused;
pub use pick::{
    BankPickOutcome, BankPickReceipt, BankPickRequest, PickKind, Select, SelectArgs, SelectOther,
    SelectOtherArgs, SelectedBank,
};
pub use request::{
    BankAction, BankCount, BankItem, BankReceipt, BankRequest, DepositArgs, OpenArgs, WithdrawArgs,
    Withdrawal,
};
pub use service::{
    SelectService, ServiceFacts, ServicePickOutcome, ServicePickReceipt, ServicePickRequest,
};
pub use stand::{AccessKind, BankStandAccess};
pub use wrappers::{Close, Deposit, Open, Withdraw};

/// The window in which the host's bank pick job must publish a receipt, in
/// wall milliseconds. It is the host-job contract, written once here and read
/// by the host worker (`host-play` `script_bank.rs` `BANK_SELECTION_WINDOW`):
/// the worker ranks and assesses candidates under this bound and publishes a
/// timeout refusal when it expires. Air fallback needs an eligible bank and
/// a conclusive route search, not a missing receipt.
pub const BANK_PICK_HOST_WINDOW_MS: u64 = 5_000;
/// Re-opens of a lost session within one transfer request (deposit or
/// withdrawal), after the first open; exhausted, the loss is terminal with
/// its original message.
///
/// Bound from the engine: while the bank modal is up the player is `busy()`
/// (`Player.ts:821-823`), so normal queues, weak queues and normal timers
/// cannot run (`Player.ts:904`, `:919`, `:953`); only the player's own
/// client packets (`Op*Handler`/`MoveClickHandler` → `clearPendingAction`,
/// an `if_button` script with `if_close`) or a strong-queued script
/// (`Player.ts:874-885`) can close it. No content strong-queues a script on
/// a player banking without an action of their own (`grep strongqueue`
/// over `content/scripts`: combat/spec/greegree/quest/minigame triggers and
/// the run button, `player_controls.rs2:15,34`), and the kernel sends no
/// packet but its own transfer clicks while a transfer is open. The one
/// reachable trigger was the host's run press (`controls:com_5`), which
/// fires at most once per energy cycle: a press needs energy ≥ 20 with run
/// off, run is forced off only at 0, and 0 → 20 takes
/// `2000 / (floor(agility/6) + 8)` non-running ticks (`Player.ts:705-707`),
/// ≥ 84 ticks at agility 99, while one session attempt is bounded at
/// 8 + 8 + 8 observed ticks (open, table, transfer). So at most one close
/// per transfer comes from content; one re-open covers it. Measured live
/// with the host guard removed (HOTFIX-0.2.1 report-r2 §F4: 20 bots, 767
/// trips): six presses landed under the open bank, each followed by the
/// engine's stop-transmit and close within a tick; the one that cut a
/// transfer resumed on its first re-open, none needed a second. The second
/// is the margin for a close the content enumeration does not produce (a
/// reconnect, `Player.ts:562`; an operator cheat, `ClientCheatHandler.ts`).
pub const MAX_BANK_REOPENS: u8 = 2;
