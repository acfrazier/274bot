//! Typed banking arguments carried by native seat starts.
//!
//! The operation identifies both the accepted fields and the meaning of
//! `quantity`. Callback handles stay in the isolate; the wire carries only
//! their fixed operation-specific presence bits.

use crate::native::request::NativeKind;
use api::snapshot::WorldTile;

/// Native operation represented by one typed bank seat start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankSeatOperation {
    None,
    OpenBooth,
    OpenNearest,
    OpenNearestWorld,
    OpenObject,
    OpenNpc,
    OpenAccess,
    Open,
    Select,
    DepositLabel,
    WithdrawLabel,
    WithdrawDelta,
    WithdrawLoad,
    DepositAll,
    DepositKeep,
    DepositMatch,
    SetNoteMode,
    Close,
    WaitReady,
    WaitSnapshotAfter,
    BankNearest,
    /// `purgePackAtBank`: open, deposit every unkept row, close, verify.
    PurgePack,
    /// `withdrawCoins`: withdraw toward a held coin target in an open bank.
    WithdrawCoins,
    /// `bankPace`: one observed game tick in the accepted session.
    Pace,
    /// `Bank.backpackReady`: side backpack readiness and optional match.
    BackpackReady,
    /// `sortBank`: reorder the open bank by the native category plan.
    Sort,
}

/// Most item rows a backpack expectation can name. The 289 backpack has 28
/// slots (`player/configs/player.inv:1-3`, `[inv] size=28`); a longer
/// expectation can never match and is carried as [`IMPOSSIBLE_PACK_ROW`].
pub const MAX_EXPECTED_PACK_ROWS: usize = 28;

/// One row of a caller's backpack expectation (`BackpackItem` slot/id/count).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankPackRow {
    pub slot: i32,
    pub id: i32,
    pub count: i32,
}

/// The single row that stands for an expectation longer than any backpack:
/// no posted slot is negative, so it never matches.
pub const IMPOSSIBLE_PACK_ROW: BankPackRow = BankPackRow {
    slot: -1,
    id: -1,
    count: -1,
};

/// Most category overrides one `sortBank` call carries: the 289 bank holds
/// `^bank_total_slots = 288` rows (`interface_bank/configs/bank.constant:1`),
/// so an override beyond that many distinct ids cannot name another row.
pub const MAX_SORT_OVERRIDES: usize = 288;

/// One `categoryOverrides` entry: an item id and its native category index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankCategoryOverride {
    pub id: i32,
    pub category: u8,
}
/// A failure while validating one native bank request.
#[derive(Debug, thiserror::Error)]
pub enum BankRequestError {
    #[error("bank seat start has no operation")]
    NoOperation,
    #[error("bank operation {operation:?} requires native kind {expected_kind:?}")]
    NativeKindMismatch {
        operation: BankSeatOperation,
        expected_kind: NativeKind,
    },
    #[error("object open-first name and op must be supplied together")]
    ObjectOpenFirstPair,
    #[error("bank operation {operation:?} does not accept an open-first object access")]
    OpenFirstNotAccepted { operation: BankSeatOperation },
    #[error("bank snapshot baseline must be finite and nonnegative")]
    InvalidSnapshotBaseline,
    #[error("bank quantity is outside the safe integer range")]
    UnsafeQuantity,
    #[error("bank operation {operation:?} carries unused fields (mask {mask:#x})")]
    UnusedFields {
        operation: BankSeatOperation,
        mask: u64,
    },
    #[error("bank operation {operation:?} has unknown callback bits {mask:#x}")]
    UnknownCallbackBits {
        operation: BankSeatOperation,
        mask: u32,
    },
    #[error("OpenObject requires object_access")]
    OpenObjectMissingAccess,
    #[error("OpenNpc requires npc_access")]
    OpenNpcMissingAccess,
    #[error("DepositLabel requires item_name")]
    DepositLabelMissingItemName,
    #[error("DepositLabel requires menu_op")]
    DepositLabelMissingMenuOp,
    #[error("WithdrawLabel requires exactly one of item_id and item_name")]
    WithdrawLabelNeedsOneSelector,
    #[error("id-based WithdrawLabel requires menu_op and no quantity")]
    IdWithdrawLabelNeedsMenuOp,
    #[error("name-based WithdrawLabel cannot combine menu_op and quantity")]
    NameWithdrawLabelConflicts,
    #[error("WithdrawDelta requires exactly one of item_id and item_name")]
    WithdrawDeltaNeedsOneSelector,
    #[error("WithdrawDelta requires quantity")]
    WithdrawDeltaMissingQuantity,
    #[error("WithdrawDelta quantity must be a positive i32")]
    WithdrawDeltaInvalidQuantity,
    #[error("name-based WithdrawDelta does not accept lands_as_id")]
    NameWithdrawDeltaHasLandsAsId,
    #[error("WithdrawLoad requires an item selector")]
    WithdrawLoadMissingSelector,
    #[error("WaitSnapshotAfter requires baseline_generation")]
    WaitSnapshotAfterMissingBaseline,
    #[error("Select origin is outside the supported bank-selection bounds")]
    SelectOriginOutOfBounds,
    #[error("bank start string count exceeds the start charge bound")]
    TooManyStrings,
    #[error("bank start text exceeds {max_bytes} bytes")]
    TextTooLong { max_bytes: usize },
    #[error("{operation:?} requires {field}")]
    MissingField {
        operation: BankSeatOperation,
        field: &'static str,
    },
    #[error("backpack expectation has more than {MAX_EXPECTED_PACK_ROWS} rows")]
    TooManyExpectedRows,
    #[error("sort category overrides exceed {MAX_SORT_OVERRIDES} entries")]
    TooManyOverrides,
}

/// Optional menu access for a named world object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankSeatObjectAccess {
    pub(crate) name: String,
    pub(crate) op: String,
    pub(crate) open_first_name: Option<String>,
    pub(crate) open_first_op: Option<String>,
}
impl BankSeatObjectAccess {
    /// Create one object access with its optional open-first pair.
    pub fn new(
        name: String,
        op: String,
        open_first_name: Option<String>,
        open_first_op: Option<String>,
    ) -> Self {
        Self {
            name,
            op,
            open_first_name,
            open_first_op,
        }
    }

    /// Return the object name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Return the object menu operation.
    pub fn op(&self) -> &str {
        &self.op
    }

    /// Return the optional name used to open the object first.
    pub fn open_first_name(&self) -> Option<&str> {
        self.open_first_name.as_deref()
    }

    /// Return the optional operation used to open the object first.
    pub fn open_first_op(&self) -> Option<&str> {
        self.open_first_op.as_deref()
    }
}

/// Optional banker conversation access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankSeatNpcAccess {
    pub(crate) name: String,
    pub(crate) op: String,
    pub(crate) choose: Option<String>,
}
impl BankSeatNpcAccess {
    /// Create one NPC access with its optional conversation choice.
    pub fn new(name: String, op: String, choose: Option<String>) -> Self {
        Self { name, op, choose }
    }

    /// Return the NPC name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Return the NPC menu operation.
    pub fn op(&self) -> &str {
        &self.op
    }

    /// Return the optional conversation choice.
    pub fn choose(&self) -> Option<&str> {
        self.choose.as_deref()
    }
}

/// Caller-selected bank location and its optional access method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankSeatDestination {
    pub(crate) tile: WorldTile,
    pub(crate) object_access: Option<BankSeatObjectAccess>,
    pub(crate) npc_access: Option<BankSeatNpcAccess>,
}
impl From<api::named_banks::NamedBank> for BankSeatDestination {
    fn from(bank: api::named_banks::NamedBank) -> Self {
        let mut dest = Self::new(bank.tile, None, None);
        let Some(definition) = bank.definition else {
            return dest;
        };
        if let Some(npc) = definition.npc {
            dest.npc_access = Some(BankSeatNpcAccess::new(
                npc.name.into(),
                npc.op.into(),
                definition.choose.map(str::to_owned),
            ));
        } else if let Some(object) = definition.object {
            dest.object_access = Some(BankSeatObjectAccess::new(
                object.name.into(),
                object.op.into(),
                definition.open_first.map(|open| open.name.into()),
                definition.open_first.map(|open| open.op.into()),
            ));
        }
        dest
    }
}

impl BankSeatDestination {
    /// Create one bank destination with its optional access methods.
    pub fn new(
        tile: WorldTile,
        object_access: Option<BankSeatObjectAccess>,
        npc_access: Option<BankSeatNpcAccess>,
    ) -> Self {
        Self {
            tile,
            object_access,
            npc_access,
        }
    }

    /// Return the destination tile.
    pub fn tile(&self) -> WorldTile {
        self.tile
    }

    /// Return the optional object access.
    pub fn object_access(&self) -> Option<&BankSeatObjectAccess> {
        self.object_access.as_ref()
    }

    /// Return the optional NPC access.
    pub fn npc_access(&self) -> Option<&BankSeatNpcAccess> {
        self.npc_access.as_ref()
    }
}

/// Select one bank item for `withdrawLoad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithdrawLoadSelector {
    /// Select the row by its object ID.
    Id(i32),
    /// Select the row by its display name.
    Name(String),
}

/// Owned arguments for one bank operation.
#[derive(Debug, Clone, PartialEq)]
pub struct BankSeatArgs {
    pub(crate) operation: BankSeatOperation,
    pub(crate) item_id: Option<i32>,
    pub(crate) item_name: Option<String>,
    pub(crate) withdraw_load_selector: Option<WithdrawLoadSelector>,
    pub(crate) menu_op: Option<String>,
    pub(crate) quantity: Option<i64>,
    pub(crate) lands_as_id: Option<i32>,
    pub(crate) stand: Option<WorldTile>,
    pub(crate) destination: Option<BankSeatDestination>,
    pub(crate) object_access: Option<BankSeatObjectAccess>,
    pub(crate) npc_access: Option<BankSeatNpcAccess>,
    pub(crate) fallback_access: Option<BankSeatObjectAccess>,
    pub(crate) return_to: Option<WorldTile>,
    pub(crate) keep_names: Vec<String>,
    pub(crate) timeout_ms: Option<f64>,
    pub(crate) baseline_generation: Option<f64>,
    pub(crate) prefer_nearby: Option<bool>,
    pub(crate) nearby_radius: Option<f64>,
    pub(crate) obstacles: Vec<String>,
    pub(crate) allow_wilderness: Option<bool>,
    pub(crate) use_mage_bank: Option<bool>,
    pub(crate) use_zanaris_bank: Option<bool>,
    pub(crate) note_mode: bool,
    pub(crate) deposit_all: bool,
    pub(crate) common_junk: bool,
    pub(crate) hooks_present: u32,
    /// `BackpackReady` expectation; `None` checks readiness only.
    pub(crate) expected_pack: Option<Vec<BankPackRow>>,
    /// `Sort` category overrides in caller order.
    pub(crate) category_overrides: Vec<BankCategoryOverride>,
}

/// Hook presence bit for methods with one synchronous `log` callback.
pub const HOOK_LOG: u32 = 1 << 0;
/// `DepositMatch` callback bits, in the fixed `match`, `log` order.
pub const DEPOSIT_MATCH_HOOK_MATCH: u32 = 1 << 0;
pub const DEPOSIT_MATCH_HOOK_LOG: u32 = 1 << 1;
/// `BankNearest` callback bits, in the fixed `deposit`, `afterDeposit`, `log` order.
pub const BANK_NEAREST_HOOK_DEPOSIT: u32 = 1 << 0;
pub const BANK_NEAREST_HOOK_AFTER_DEPOSIT: u32 = 1 << 1;
pub const BANK_NEAREST_HOOK_LOG: u32 = 1 << 2;

pub fn bank_withdraw_count_number(count: f64) -> Option<i64> {
    (count.fract() == 0.0 && (1.0..=f64::from(i32::MAX)).contains(&count)).then_some(count as i64)
}

mod args;
mod args_options;
mod validate;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const F_ITEM_ID: u64 = 1 << 0;
const F_ITEM_NAME: u64 = 1 << 1;
const F_MENU_OP: u64 = 1 << 2;
const F_QUANTITY: u64 = 1 << 3;
const F_LANDS_AS_ID: u64 = 1 << 4;
const F_STAND: u64 = 1 << 5;
const F_DESTINATION: u64 = 1 << 6;
const F_OBJECT_ACCESS: u64 = 1 << 7;
const F_NPC_ACCESS: u64 = 1 << 8;
const F_FALLBACK_ACCESS: u64 = 1 << 9;
const F_RETURN_TO: u64 = 1 << 10;
const F_KEEP_NAMES: u64 = 1 << 11;
const F_TIMEOUT_MS: u64 = 1 << 12;
const F_BASELINE_GENERATION: u64 = 1 << 13;
const F_PREFER_NEARBY: u64 = 1 << 14;
const F_NEARBY_RADIUS: u64 = 1 << 15;
const F_OBSTACLES: u64 = 1 << 16;
const F_ALLOW_WILDERNESS: u64 = 1 << 17;
const F_USE_MAGE_BANK: u64 = 1 << 18;
const F_USE_ZANARIS_BANK: u64 = 1 << 19;
const F_NOTE_MODE: u64 = 1 << 20;
const F_DEPOSIT_ALL: u64 = 1 << 21;
const F_COMMON_JUNK: u64 = 1 << 22;
const F_HOOKS: u64 = 1 << 23;
const F_WITHDRAW_LOAD_SELECTOR: u64 = 1 << 24;
const F_EXPECTED_PACK: u64 = 1 << 25;
const F_CATEGORY_OVERRIDES: u64 = 1 << 26;

/// The field mask each operation may populate (`validate`'s `allowed_fields`).
const ALLOWED_FIELDS: &[(BankSeatOperation, u64)] = &[
    (BankSeatOperation::None, 0),
    (BankSeatOperation::OpenBooth, F_STAND | F_OBJECT_ACCESS),
    (BankSeatOperation::OpenNearest, F_OBJECT_ACCESS),
    (BankSeatOperation::OpenNearestWorld, 0),
    (BankSeatOperation::OpenObject, F_OBJECT_ACCESS | F_HOOKS),
    (BankSeatOperation::OpenNpc, F_NPC_ACCESS | F_HOOKS),
    (
        BankSeatOperation::OpenAccess,
        F_OBJECT_ACCESS | F_NPC_ACCESS | F_FALLBACK_ACCESS | F_HOOKS,
    ),
    (
        BankSeatOperation::Open,
        F_STAND
            | F_DESTINATION
            | F_OBJECT_ACCESS
            | F_PREFER_NEARBY
            | F_NEARBY_RADIUS
            | F_OBSTACLES
            | F_HOOKS,
    ),
    (
        BankSeatOperation::Select,
        F_STAND | F_ALLOW_WILDERNESS | F_USE_MAGE_BANK | F_USE_ZANARIS_BANK,
    ),
    (BankSeatOperation::DepositLabel, F_ITEM_NAME | F_MENU_OP),
    (
        BankSeatOperation::WithdrawLabel,
        F_ITEM_ID | F_ITEM_NAME | F_MENU_OP | F_QUANTITY,
    ),
    (
        BankSeatOperation::WithdrawDelta,
        F_ITEM_ID | F_ITEM_NAME | F_QUANTITY | F_LANDS_AS_ID,
    ),
    (BankSeatOperation::WithdrawLoad, F_WITHDRAW_LOAD_SELECTOR),
    (BankSeatOperation::DepositAll, 0),
    (BankSeatOperation::DepositKeep, F_KEEP_NAMES),
    (BankSeatOperation::DepositMatch, F_HOOKS),
    (BankSeatOperation::SetNoteMode, F_NOTE_MODE),
    (BankSeatOperation::Close, F_TIMEOUT_MS),
    (BankSeatOperation::WaitReady, F_TIMEOUT_MS | F_HOOKS),
    (
        BankSeatOperation::WaitSnapshotAfter,
        F_TIMEOUT_MS | F_BASELINE_GENERATION,
    ),
    (
        BankSeatOperation::BankNearest,
        F_DESTINATION | F_OBJECT_ACCESS | F_RETURN_TO | F_DEPOSIT_ALL | F_COMMON_JUNK | F_HOOKS,
    ),
    (
        BankSeatOperation::PurgePack,
        F_STAND
            | F_DESTINATION
            | F_OBJECT_ACCESS
            | F_PREFER_NEARBY
            | F_OBSTACLES
            | F_KEEP_NAMES
            | F_HOOKS,
    ),
    (
        BankSeatOperation::WithdrawCoins,
        F_ITEM_NAME | F_QUANTITY | F_HOOKS,
    ),
    (BankSeatOperation::Pace, 0),
    (BankSeatOperation::BackpackReady, F_EXPECTED_PACK | F_HOOKS),
    (BankSeatOperation::Sort, F_CATEGORY_OVERRIDES | F_HOOKS),
];

/// The fields an operation may populate; an operation missing from the table allows none.
fn allowed_fields(operation: BankSeatOperation) -> u64 {
    ALLOWED_FIELDS
        .iter()
        .find(|(candidate, _)| *candidate == operation)
        .map_or(0, |(_, fields)| *fields)
}

pub fn bank_hook_bit(operation: BankSeatOperation, member: &str) -> u32 {
    use BankSeatOperation as Op;
    match (operation, member) {
        (Op::DepositMatch, "match") => DEPOSIT_MATCH_HOOK_MATCH,
        (Op::DepositMatch, "log") => DEPOSIT_MATCH_HOOK_LOG,
        (Op::BankNearest, "deposit") => BANK_NEAREST_HOOK_DEPOSIT,
        (Op::BankNearest, "afterDeposit") => BANK_NEAREST_HOOK_AFTER_DEPOSIT,
        (Op::BankNearest, "log") => BANK_NEAREST_HOOK_LOG,
        (_, "log") => hook_mask(operation) & HOOK_LOG,
        _ => 0,
    }
}

fn hook_mask(operation: BankSeatOperation) -> u32 {
    match operation {
        BankSeatOperation::OpenObject
        | BankSeatOperation::OpenNpc
        | BankSeatOperation::OpenAccess
        | BankSeatOperation::Open
        | BankSeatOperation::WaitReady
        | BankSeatOperation::PurgePack
        | BankSeatOperation::WithdrawCoins
        | BankSeatOperation::BackpackReady
        | BankSeatOperation::Sort => HOOK_LOG,
        BankSeatOperation::DepositMatch => DEPOSIT_MATCH_HOOK_MATCH | DEPOSIT_MATCH_HOOK_LOG,
        BankSeatOperation::BankNearest => {
            BANK_NEAREST_HOOK_DEPOSIT | BANK_NEAREST_HOOK_AFTER_DEPOSIT | BANK_NEAREST_HOOK_LOG
        }
        _ => 0,
    }
}

fn validate_access(access: &Option<BankSeatObjectAccess>) -> Result<(), BankRequestError> {
    if let Some(access) = access {
        require(
            access.open_first_name.is_some() == access.open_first_op.is_some(),
            BankRequestError::ObjectOpenFirstPair,
        )?;
    }
    Ok(())
}

fn has_open_first(access: &BankSeatObjectAccess) -> bool {
    access.open_first_name.is_some() || access.open_first_op.is_some()
}

fn add_object_text(
    bytes: &mut usize,
    strings: &mut usize,
    access: &BankSeatObjectAccess,
) -> Result<(), BankRequestError> {
    add_text_bound(bytes, strings, &access.name)?;
    add_text_bound(bytes, strings, &access.op)?;
    if let Some(name) = &access.open_first_name {
        add_text_bound(bytes, strings, name)?;
    }
    if let Some(op) = &access.open_first_op {
        add_text_bound(bytes, strings, op)?;
    }
    Ok(())
}

fn add_npc_text(
    bytes: &mut usize,
    strings: &mut usize,
    access: &BankSeatNpcAccess,
) -> Result<(), BankRequestError> {
    add_text_bound(bytes, strings, &access.name)?;
    add_text_bound(bytes, strings, &access.op)?;
    if let Some(choose) = &access.choose {
        add_text_bound(bytes, strings, choose)?;
    }
    Ok(())
}

fn add_text_bound(
    bytes: &mut usize,
    strings: &mut usize,
    value: &str,
) -> Result<(), BankRequestError> {
    *bytes = bytes
        .checked_add(value.len())
        .filter(|total| *total <= MAX_START_CHARGE)
        .ok_or(BankRequestError::TextTooLong {
            max_bytes: MAX_START_CHARGE,
        })?;
    *strings += 1;
    Ok(())
}

fn require(condition: bool, error: BankRequestError) -> Result<(), BankRequestError> {
    if condition {
        Ok(())
    } else {
        Err(error)
    }
}

const MAX_START_CHARGE: usize = api::script_contract::MAX_START_CHARGE;
