//! Inventory-first acquisition shared by native consumers.
//!
//! Quantities are final held targets. A usable minimum can be below the
//! target. Bank hints require a visit before they can refuse a request.

pub mod buy;
pub mod dag;
/// The flax-pocket search and carve (`api/acquisition/flaxPocket.ts`).
pub mod plan;
pub mod run;
pub mod seat;
pub(crate) mod shop_run;
/// The gathering-tool vendors, prices and planners of `ToolAcquire.ts`.
pub mod tool;
pub mod vendor;

#[cfg(test)]
pub(crate) mod test_fixture;

use crate::bank::ops::{KeepRule, MAX_MEMO};
use crate::native::{ActionError, WalkOptions};
use crate::native_bank::{BankAction, BankReceipt, Withdrawal};
use api::bank_memory::Origin;
use api::game_data::SelectedGameData;
use api::named_banks::NamedBank;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{ItemView, WorldTile};
use std::sync::Arc;

/// Items refused by the engine's `bank_check_allowed` content:
/// `content/scripts/interface_bank/scripts/bank.rs2:129-149` names the box,
/// anthems and monkey. Its `unbankable` parameter is true on the lamp in
/// `content/scripts/general/configs/xplamp.obj:13` and the toad in
/// `content/scripts/quests/quest_chompybird/configs/quest_chompybird.obj:74`.
/// The box refusal is silent and calls `try_add_macro_cube` before returning
/// false, so a missing transfer cannot distinguish it from an ordinary no-op.
pub(crate) const UNBANKABLE_ALIASES: &[&str] = &[
    "macro_cube",
    "misc_awful_anthem",
    "misc_good_anthem",
    "mm_monkey_in_backpack",
    "macro_genilamp",
    "bloated_toad",
];
const _: () = assert!(UNBANKABLE_ALIASES.len() <= u8::BITS as usize);

pub(crate) fn unbankable_index(selected: &SelectedGameData, item: &ItemView) -> Option<usize> {
    let alias = selected.item_by_id(item.def.id)?.alias.as_deref()?;
    UNBANKABLE_ALIASES.iter().position(|known| *known == alias)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Held,
    Carried,
    /// A carried item covers the need. A held item also requires one wear.
    Wielded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeedKind {
    Required,
    Optional,
}

/// Sources allowed for one need, independently of other needs in the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceSet(u8);

impl SourceSet {
    pub const PACK: Self = Self(1);
    pub const WORN: Self = Self(2);
    pub const BANK: Self = Self(4);
    pub const SHOP: Self = Self(8);
    pub const CHILD: Self = Self(16);
    /// Static map ground spawns that can be taken.
    pub const GROUND: Self = Self(32);
    /// Skill gathering and field harvests.
    pub const GATHER: Self = Self(64);
    /// Recipe transformations of held ingredients.
    pub const CRAFT: Self = Self(128);
    /// Every self-sufficient acquisition source outside child recipes.
    pub const SELF_SUFFICIENT: Self = Self::PACK
        .or(Self::WORN)
        .or(Self::BANK)
        .or(Self::SHOP)
        .or(Self::GROUND)
        .or(Self::GATHER)
        .or(Self::CRAFT);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// The union, usable in constants.
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Sources allowed for one explicit [`AcquireMethod`].
    pub const fn for_method(method: AcquireMethod) -> Self {
        match method {
            AcquireMethod::Auto => Self::SELF_SUFFICIENT,
            AcquireMethod::Bank => Self::PACK.or(Self::WORN).or(Self::BANK),
            AcquireMethod::Shop => Self::PACK.or(Self::WORN).or(Self::BANK).or(Self::SHOP),
            AcquireMethod::Ground => Self::PACK.or(Self::WORN).or(Self::GROUND),
            AcquireMethod::Gather => Self::PACK.or(Self::WORN).or(Self::GATHER),
            AcquireMethod::Craft => Self::PACK
                .or(Self::WORN)
                .or(Self::BANK)
                .or(Self::SHOP)
                .or(Self::GATHER)
                .or(Self::CRAFT),
        }
    }
}

/// Optional caller method filter for [`SourceSet`] acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AcquireMethod {
    #[default]
    Auto,
    Bank,
    Shop,
    Ground,
    Gather,
    Craft,
}

impl AcquireMethod {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "bank" => Some(Self::Bank),
            "shop" | "buy" => Some(Self::Shop),
            "ground" | "spawn" => Some(Self::Ground),
            "gather" | "harvest" => Some(Self::Gather),
            "craft" | "make" | "smelt" | "smith" | "cook" => Some(Self::Craft),
            _ => None,
        }
    }
}

impl std::ops::BitOr for SourceSet {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Fetch-order policy for one need. Bit `i` marks `alternatives[i]` as a
/// fallback tier; owned-item checks continue to use the original preference
/// order.
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    pub tried_last: u16,
}

#[derive(Debug, Clone)]
pub struct Need {
    pub item: i32,
    pub name: Arc<str>,
    /// Final desired count, never an amount to add.
    pub target: i32,
    /// Smallest count that permits the consumer to continue.
    pub minimum: i32,
    pub presence: Presence,
    pub kind: NeedKind,
    pub sources: SourceSet,
    /// Acceptable ids in preference order. Empty means the exact item only.
    pub alternatives: Arc<[i32]>,
    /// Fetch policy. This does not change which acceptable item already meets
    /// the need.
    pub fetch: FetchOptions,
}

pub enum DepositSpec {
    Ids {
        products: Arc<[i32]>,
        keep: Arc<[KeepRule]>,
    },
    Capacity {
        keep: Arc<[i32]>,
        slots: u8,
    },
}

pub struct BankChoice {
    pub bank: Option<NamedBank>,
    pub explicit: Option<Arc<str>>,
    pub required: bool,
}

#[non_exhaustive]
pub enum BankStage {
    Planned,
    Authored(Arc<[BankAction]>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseBank {
    Close,
    LeaveOpen,
}

pub enum VendorChoice {
    None,
    Nearest,
    Explicit {
        keeper_config: Arc<str>,
        anchor: Option<WorldTile>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoinPolicy {
    None,
    ForPurchase { sources: SourceSet },
}

pub struct AcquireRequest {
    pub needs: Arc<[Need]>,
    pub deposit: Option<DepositSpec>,
    pub bank: BankChoice,
    pub stage: BankStage,
    pub partial_ok: bool,
    pub close: CloseBank,
    pub vendor: VendorChoice,
    pub coins: CoinPolicy,
    pub walk: WalkOptions,
    pub required_after: EvidenceStamp,
}

/// How an authored bank sequence ends: whether its bank must be open, and
/// whether a partial fill is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankSequence {
    pub required: bool,
    pub partial_ok: bool,
}

impl AcquireRequest {
    /// An authored bank sequence keeps the bank open for the next step.
    pub fn bank_actions(
        bank: Option<NamedBank>,
        sequence: BankSequence,
        actions: Arc<[BankAction]>,
        required_after: EvidenceStamp,
    ) -> Self {
        let BankSequence {
            required,
            partial_ok,
        } = sequence;
        Self {
            needs: Arc::from([]),
            deposit: None,
            bank: BankChoice {
                bank,
                explicit: None,
                required,
            },
            stage: BankStage::Authored(actions),
            partial_ok,
            close: CloseBank::LeaveOpen,
            vendor: VendorChoice::None,
            coins: CoinPolicy::None,
            walk: WalkOptions::default(),
            required_after,
        }
    }
}

/// Immutable content and the current world's membership, stat and quest gates.
#[derive(Clone, Copy, Default)]
pub struct WorldFacts<'a> {
    /// Bank-only acquisition does not need selected shop facts.
    pub data: Option<&'a SelectedGameData>,
    pub owned_data: Option<&'a Arc<SelectedGameData>>,
    pub recipes: Option<&'a Arc<api::recipes::RecipeCatalog>>,
    pub gather: Option<&'a Arc<api::gather_methods::GatherCatalog>>,
    pub members: bool,
    pub allow_wilderness: bool,
    pub wilderness: Option<&'a dyn crate::native::WildernessLevels>,
    pub stats: &'a [api::snapshot::StatView],
    pub quests: Option<&'a dyn dag::QuestProgress>,
    pub protected_slots: u8,
}

/// A planned recipe-DAG run and the immutable catalogs its executor reads.
pub struct PlannedDag {
    pub plan: dag::DagPlan,
    pub data: Option<Arc<SelectedGameData>>,
    pub recipes: Arc<api::recipes::RecipeCatalog>,
    pub gather: Option<Arc<api::gather_methods::GatherCatalog>>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "the bounded plan stays inline so planning does not allocate a box"
)]
pub enum AcquireVerdict {
    Satisfied,
    Plan(AcquirePlan),
    Blocked(AcquireBlock),
}

/// One planned shop need after pack, worn and planned bank coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Purchase {
    /// The index in the original request, retained for refusal and wake facts.
    pub need: u8,
    pub item: i32,
    /// Final held targets after any covering worn item is subtracted.
    pub target: i32,
    pub minimum: i32,
}

/// Fixed-size work produced by the incremental planner.
pub struct AcquirePlan {
    pub(crate) withdrawals: [Option<Withdrawal>; MAX_MEMO],
    pub(crate) withdrawal_count: usize,
    pub(crate) wears: [Option<i32>; MAX_MEMO],
    pub(crate) wear_count: usize,
    pub(crate) purchases: [Option<Purchase>; MAX_MEMO],
    pub(crate) purchase_count: usize,
    pub(crate) dag: Option<Arc<PlannedDag>>,
    pub(crate) scan: bool,
    pub(crate) child: Option<u8>,
    pub(crate) authored: bool,
    pub looked: Looked,
}

impl AcquirePlan {
    pub(crate) fn empty() -> Self {
        Self {
            withdrawals: std::array::from_fn(|_| None),
            withdrawal_count: 0,
            wears: [None; MAX_MEMO],
            wear_count: 0,
            purchases: [None; MAX_MEMO],
            purchase_count: 0,
            dag: None,
            scan: false,
            child: None,
            authored: false,
            looked: Looked::default(),
        }
    }

    pub fn authored() -> Self {
        Self {
            authored: true,
            ..Self::empty()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockReason {
    AuthoredShortage,
    SupplyMissing,
    TooFewCoins {
        needed: i64,
        held: i64,
        banked: i64,
    },
    VendorUnreachable,
    VendorPickUndecided,
    NoVendor,
    NoStock {
        restock_ticks: i32,
        refused_at_tick: u64,
        aligned_to: Option<u64>,
        revisit_due: u64,
    },
    NoSpace {
        slots_needed: i32,
    },
    /// Every way to make the item needs a stat level the player lacks. The
    /// planner never plans a skill grind.
    MissingSkill {
        skill: &'static str,
        have: u8,
        need: u8,
        step_item: Arc<str>,
    },
    /// Every way to make the item needs a quest that is not complete.
    MissingQuest {
        quest: Arc<str>,
        step_item: Arc<str>,
    },
    /// The only ways to make the item are members content on a free world.
    MembersOnlyItem {
        step_item: Arc<str>,
    },
    /// The only available source lies in the Wilderness and Wilderness travel is disabled.
    WildernessDisabled {
        step_item: Arc<str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankSeen {
    pub origin: Origin,
    pub observed_at_unix: u64,
    pub rows: u16,
    pub count: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorOutcome {
    Routed { cost: u32 },
    NoPath,
    Undecided,
    OutOfStock,
    MembersOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VendorTried {
    pub keeper_id: i32,
    pub outcome: VendorOutcome,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Looked {
    pub pack: i32,
    pub worn: i32,
    pub bank: Option<BankSeen>,
    pub vendors: [Option<VendorTried>; 3],
    pub more_vendors: u8,
    pub short_of_target: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquireBlock {
    pub item: Arc<str>,
    pub need: u8,
    pub reason: BlockReason,
    pub looked: Looked,
    pub message: Arc<str>,
}

impl BlockReason {
    fn dag_code(&self) -> Option<&'static str> {
        match self {
            Self::MissingSkill { .. } => Some("missing-skill"),
            Self::MissingQuest { .. } => Some("missing-quest"),
            Self::MembersOnlyItem { .. } => Some("members-only-item"),
            Self::WildernessDisabled { .. } => Some("wilderness-disabled"),
            _ => None,
        }
    }
}

impl AcquireBlock {
    pub fn code(&self) -> &'static str {
        if let Some(code) = self.reason.dag_code() {
            return code;
        }
        match self.reason {
            BlockReason::AuthoredShortage | BlockReason::SupplyMissing => "supply-missing",
            BlockReason::TooFewCoins { .. } => "too-few-coins",
            BlockReason::VendorUnreachable => "vendor-unreachable",
            BlockReason::VendorPickUndecided => "vendor-pick-undecided",
            BlockReason::NoVendor => "no-vendor",
            BlockReason::NoStock { .. } => "no-stock",
            BlockReason::NoSpace { .. } => "no-space",
            _ => unreachable!("dag_code handled above"),
        }
    }

    pub fn action_error(&self) -> ActionError {
        ActionError::Blocked(Arc::clone(&self.message))
    }
}

pub enum AcquireOutcome {
    Done(AcquireReceipt),
    ChildDue { need: u8 },
}

pub struct AcquireReceipt {
    pub complete: bool,
    pub withdrew_any: bool,
    pub deposited: u32,
    pub kept_unbankable: bool,
    pub bank_open: bool,
    /// Sum of observed landed shop units, never planned button quantities.
    pub bought: u32,
    pub last_bank: Option<BankReceipt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenGate {
    Open,
    Hold,
}
