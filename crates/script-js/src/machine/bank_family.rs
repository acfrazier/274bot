//! Bank family descriptors and operation routing.

use script::bank::request::BankSeatOperation as Op;

use script::native;

/// Closed bank family descriptor. This table does not depend on the old
/// behaviorful machine implementations.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BankFamilyDescriptor {
    pub(crate) name: &'static str,
    pub(crate) callbacks: &'static [&'static str],
    pub(crate) kind: native::request::NativeKind,
    pub(crate) exclusive_group: Option<&'static str>,
    /// The seat operations this family starts.
    pub(crate) operations: &'static [Op],
}

const BANK_NO_CALLBACKS: &[&str] = &[];
const BANK_LOG_CALLBACK: &[&str] = &["log"];
const BANK_DEPOSIT_CALLBACKS: &[&str] = &["match", "log"];
const BANK_NEAREST_CALLBACKS: &[&str] = &["deposit", "afterDeposit", "log"];

pub(super) const SHOP_BUY_BY_ID_FAMILY: &str = "shop-buy-by-id";
pub(crate) const BANK_FAMILY_DESCRIPTORS: &[BankFamilyDescriptor] = &[
    BankFamilyDescriptor {
        name: "bank_op",
        callbacks: BANK_NO_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[Op::DepositLabel, Op::WithdrawLabel, Op::WithdrawDelta],
    },
    BankFamilyDescriptor {
        name: "bank_withdraw_load",
        callbacks: BANK_NO_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[Op::WithdrawLoad],
    },
    BankFamilyDescriptor {
        name: "bank_note_mode",
        callbacks: BANK_NO_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[Op::SetNoteMode],
    },
    BankFamilyDescriptor {
        name: "bank_close",
        callbacks: BANK_NO_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[Op::Close],
    },
    BankFamilyDescriptor {
        name: "bank_deposit",
        callbacks: BANK_DEPOSIT_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[Op::DepositAll, Op::DepositKeep, Op::DepositMatch],
    },
    BankFamilyDescriptor {
        name: "bank_open",
        callbacks: BANK_NO_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: Some("bank_open"),
        operations: &[Op::OpenBooth, Op::OpenNearest, Op::OpenNearestWorld],
    },
    BankFamilyDescriptor {
        name: "bank_access",
        callbacks: BANK_LOG_CALLBACK,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: Some("bank_open"),
        operations: &[Op::OpenObject],
    },
    BankFamilyDescriptor {
        name: "bank_npc_access",
        callbacks: BANK_LOG_CALLBACK,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: Some("bank_open"),
        operations: &[Op::OpenNpc],
    },
    BankFamilyDescriptor {
        name: "bank_open_access",
        callbacks: BANK_LOG_CALLBACK,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: Some("bank_open"),
        operations: &[Op::OpenAccess],
    },
    BankFamilyDescriptor {
        name: "banking_open",
        callbacks: BANK_LOG_CALLBACK,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: Some("bank_open"),
        operations: &[Op::Open],
    },
    BankFamilyDescriptor {
        name: "bank_select",
        callbacks: BANK_NO_CALLBACKS,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: Some("bank_select"),
        operations: &[Op::Select],
    },
    BankFamilyDescriptor {
        name: "bank_nearest",
        callbacks: BANK_NEAREST_CALLBACKS,
        kind: native::request::NativeKind::BankNearest,
        exclusive_group: None,
        operations: &[Op::BankNearest],
    },
    BankFamilyDescriptor {
        name: "bank_wait",
        callbacks: BANK_LOG_CALLBACK,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[Op::WaitReady, Op::WaitSnapshotAfter],
    },
    BankFamilyDescriptor {
        name: "bank_task",
        callbacks: BANK_LOG_CALLBACK,
        kind: native::request::NativeKind::BankPlan,
        exclusive_group: None,
        operations: &[
            Op::PurgePack,
            Op::WithdrawCoins,
            Op::Pace,
            Op::BackpackReady,
            Op::Sort,
        ],
    },
];

pub(super) fn bank_family_descriptor(name: &str) -> Option<&'static BankFamilyDescriptor> {
    BANK_FAMILY_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.name == name)
}

/// The bank family whose seat operations include `operation`. A validated bank start always has
/// one; `Op::None` is never validated.
pub(super) fn bank_family_for_operation(operation: Op) -> &'static str {
    BANK_FAMILY_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.operations.contains(&operation))
        .map(|descriptor| descriptor.name)
        .expect("bank start operation is validated")
}

pub(super) fn bank_transfer_operation(operation: Op) -> bool {
    matches!(
        operation,
        Op::DepositLabel
            | Op::WithdrawLabel
            | Op::WithdrawDelta
            | Op::WithdrawLoad
            | Op::DepositAll
            | Op::DepositKeep
            | Op::DepositMatch
            | Op::PurgePack
            | Op::WithdrawCoins
            | Op::Sort
    )
}
