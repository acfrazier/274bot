//! Slot-owned bank operations and the BankNearest callback continuation.
//!
//! Only the running primitive owns a native action. The trip releases that
//! action before afterDeposit, so a callback may start its own bank operation.
use super::*;

#[path = "bank/backpack.rs"]
mod backpack;
#[path = "bank/row.rs"]
mod row;
#[path = "bank/row_poll.rs"]
mod row_poll;
#[path = "bank/row_start.rs"]
mod row_start;
#[path = "bank/selection.rs"]
mod selection;
#[cfg(test)]
#[path = "bank/tests.rs"]
mod tests;
#[path = "bank/tick.rs"]
mod tick;

use self::backpack::*;
use self::row::*;
pub(in crate::slot) use self::selection::*;
