//! The requests a bank machine runs, and the receipts they settle to.

use super::stand::BankStandAccess;
use crate::bank::ops::KeepRule;
use api::named_banks::NamedBank;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Withdrawal {
    pub id: i32,
    pub name: Arc<str>,
    /// Exact final inventory count, not an amount to add.
    pub target: i32,
}

pub struct OpenArgs {
    pub access: Arc<BankStandAccess>,
}

pub struct DepositArgs {
    pub products: Arc<[i32]>,
    pub keep: Arc<[KeepRule]>,
    /// The stand that opened this session; a session lost before the
    /// deposit settles is re-opened from it (`MAX_BANK_REOPENS`).
    pub access: Option<Arc<BankStandAccess>>,
}

pub struct WithdrawArgs {
    pub withdrawals: Arc<[Withdrawal]>,
    /// The stand that opened this session; see [`DepositArgs::access`].
    pub access: Option<Arc<BankStandAccess>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankItem {
    pub id: i32,
    pub name: Arc<str>,
}

#[derive(Debug, Clone)]
pub enum BankAction {
    Scan,
    OpenStand {
        access: Arc<BankStandAccess>,
    },
    Withdraw {
        item: BankItem,
        qty: i32,
    },
    /// First listed, held-or-banked alternative. Callers order strongest to
    /// weakest after applying stat/quest gates.
    WithdrawAny {
        items: Arc<[BankItem]>,
        qty: i32,
    },
    WithdrawTo {
        withdrawals: Arc<[Withdrawal]>,
    },
    Deposit {
        item: BankItem,
    },
    DepositAll {
        keep: Arc<[i32]>,
    },
    DepositProducts {
        products: Arc<[i32]>,
        keep: Arc<[KeepRule]>,
    },
    /// Deposit exactly `slots` safe inventory rows, preserving all `keep` ids.
    DepositCapacity {
        keep: Arc<[i32]>,
        /// One runtime-selected survival item preserved without copying `keep`.
        extra_keep: Option<i32>,
        slots: u8,
    },
    Close,
}

#[derive(Debug, Clone)]
pub struct BankRequest {
    pub bank: Option<NamedBank>,
    pub action: BankAction,
    pub partial_ok: bool,
    /// The stand that opened the session a transfer verb runs in. A
    /// transfer that loses its session re-opens the stand and resumes;
    /// without it the loss is terminal. Ignored by `OpenStand` (its own
    /// access), `Scan` and `Close`.
    pub access: Option<Arc<BankStandAccess>>,
}

/// One protected pack row's count before a deposit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankCount {
    pub id: i32,
    pub count: i32,
}

/// What a bank action settled to. The bank's rows are not carried here: the
/// host observes the open table into the account's bank memory
/// (design-bank-snapshot §1.3), which every reader borrows through
/// `SnapshotView::stock()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankReceipt {
    pub complete: bool,
    /// Units whose deposit the bank machine confirmed in the observed rows.
    pub deposited: u32,
}
