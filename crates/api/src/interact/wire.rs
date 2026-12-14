use crate::snapshot::{GroundItemView, ItemView, LocView, NpcView, PlayerView, WorldTile};
use std::sync::Arc;

/// Which snapshot view an interaction targets. Carries a borrow of the
/// view so identity (`index`/`tile`/`component_id`) survives until send.
#[derive(Debug, Clone)]
pub enum OpTarget<'a> {
    Npc(&'a NpcView),
    Player(&'a PlayerView),
    Loc(&'a LocView),
    GroundItem(&'a GroundItemView),
    Item(&'a ItemView),
}

/// One resolved wire interaction, ready to dispatch through [`Driver`].
/// `Walk` tiles are absolute world tiles (the `tryMove` path translates
/// through [`Driver::build_base`]); `Login` carries the full credential
/// pair so the command is self-contained.
#[derive(Debug, Clone)]
pub enum WireCommand<'a> {
    Op {
        target: OpTarget<'a>,
        operation: i32,
    },
    UseItem {
        select: &'a ItemView,
        target: OpTarget<'a>,
    },
    UseWidget {
        component_id: i32,
        target: OpTarget<'a>,
    },
    Button {
        component_id: i32,
        button_type: i32,
    },
    Continue {
        component_id: i32,
    },
    Close,
    Count {
        value: i32,
    },
    Walk {
        tile: WorldTile,
    },
    /// Scene walk that lets the client settle at its nearest reachable tile.
    WalkNearest {
        tile: WorldTile,
    },
    DoorStep {
        tile: WorldTile,
    },
    SideTab {
        tab: i32,
    },
    Login {
        username: String,
        password: String,
    },
    ClearLocalModal {
        component_id: i32,
    },
    /// Drag an inventory-component row to another slot (`INV_BUTTOND`).
    Drag {
        component_id: i32,
        slot: i32,
        target_slot: i32,
        insert: bool,
    },
    /// A public `MESSAGE_PUBLIC` packet built by `prot::Send::message_public`.
    PublicMessage {
        text: String,
    },
    /// One 3-tick woodcutting batch (`OPHELDU`, `IF_BUTTON`, `CLOSE_MODAL`, `OPLOC1..5`)
    /// validated as a unit and flushed in a single outbound write.
    WoodcutBatch(WoodcutBatch),
}

/// Parameters for a validated 3-tick woodcutting packet batch (`OPHELDU`,
/// `IF_BUTTON`, `CLOSE_MODAL`, `OPLOC1..5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WoodcutBatch {
    /// Knife inventory item id.
    pub knife_id: i32,
    /// Knife inventory slot.
    pub knife_slot: i32,
    /// Knife inventory component id.
    pub knife_com_id: i32,
    /// Carrier log inventory item id.
    pub carrier_id: i32,
    /// Carrier log inventory slot.
    pub carrier_slot: i32,
    /// Carrier log inventory component id.
    pub carrier_com_id: i32,
    /// Target tree loc id.
    pub loc_id: i32,
    /// Target tree world X coordinate.
    pub loc_x: i32,
    /// Target tree world Z coordinate.
    pub loc_z: i32,
    /// 1-based loc op index (`1..=5`).
    pub loc_op: i32,
    /// Make-1 button component id (`8889` for `skill_multi3`, `8874` for `skill_multi2`).
    pub make_one: i32,
}

/// One posted shop row a fixed Buy/Sell op acts on: the obj id, the
/// container slot and the component id. The triple is the row's identity on
/// the posted page; a display name is not (two objs can share one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShopRow {
    /// The posted item's obj id (`it.def.id`), the selector callers hold.
    pub id: i32,
    /// The container slot the posted row occupies (`it.slot`).
    pub slot: i32,
    /// The component id posting the row (`it.component_id`).
    pub component: i32,
}

/// One posted shop obj that shares a display name with another. The obj id
/// is the selector the caller must use instead of the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShopCandidate {
    /// The obj id to pass in [`ShopRow::id`].
    pub id: i32,
    /// The display name every candidate shares.
    pub name: String,
    /// The container slot this candidate occupies.
    pub slot: i32,
    /// The component id posting this candidate.
    pub component: i32,
}

/// Why a display name did not resolve to exactly one posted shop row.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShopNameError {
    /// No posted row in the selected container has that display name.
    #[error("no posted shop row has that display name")]
    NoMatch,
    /// Several posted objs share the display name; each candidate is named
    /// so the caller can pass its obj id.
    #[error("more than one posted shop obj shares that display name; select one by obj id")]
    Ambiguous(Arc<[ShopCandidate]>),
}

/// One held pack row the Wear action selects: the obj id and the
/// inventory slot holding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackRow {
    /// The held item's obj id.
    pub id: i32,
    /// The inventory slot holding the item.
    pub slot: i32,
}

/// One held pack obj that shares a display name with another. The obj id is
/// the selector the caller must use instead of the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackCandidate {
    /// The obj id to pass in [`PackRow::id`].
    pub id: i32,
    /// The display name every candidate shares.
    pub name: String,
    /// The inventory slot holding this candidate.
    pub slot: i32,
}

/// Why the Wear action did not resolve exactly one held pack row.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackNameError {
    /// No held pack row matches the requested obj id, slot or display name.
    #[error("no held pack row matches that selector")]
    NoMatch,
    /// Several held objs share the display name; each candidate is named so
    /// the caller can select one by its obj id.
    #[error("more than one held pack obj shares that display name; select one by obj id")]
    Ambiguous(Arc<[PackCandidate]>),
}

/// Why a wire interaction was refused before dispatch. Every variant is one
/// precondition or legality check the task-9 gate runs; the host surfaces
/// these verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendReason {
    NotAttached,
    NotIngame,
    SceneUnavailable,
    OffScene,
    LevelMismatch,
    StaleTarget,
    InvalidAction,
    UnsupportedTarget,
    ComponentNotVisible,
    ClientSideOnly,
    TargetMaskMismatch,
    CountDialogOpen,
    NoCountDialog,
    InvalidCount,
    NoModalOpen,
    NoContinue,
    NoChoice,
    Unreachable,
    InvalidTab,
    AlreadyIngame,
    DriverRejected,
    /// The client did not build the requested action and target row.
    MenuUnavailable,
    /// More than one current row matches the requested identity.
    MenuAmbiguous,
    /// Current selection, visibility, or input state excludes the action.
    MenuIneligible,
    /// The observation belongs to another client connection.
    StaleSession,
    /// The observation belongs to another scene.
    StaleScene,
    /// A display-name shop selector matched more than one posted obj. The
    /// name ops return the candidates through [`ShopNameError::Ambiguous`];
    /// this one-byte marker is the refusal for a caller that only carries a
    /// [`SendReason`].
    AmbiguousShopName,
}

/// The outcome of a wire interaction: the command was accepted and sent at
/// `tick`, or refused at `tick` with a [`SendReason`].
#[derive(Debug, Clone)]
pub enum SendResult<'a> {
    Sent { tick: u64, command: WireCommand<'a> },
    Refused { tick: u64, reason: SendReason },
}

/// How an `Interactions::interact` action is expressed. The `Regex`
/// variant is deferred; `Label` and `Operation` cover the m8aq string/
/// number arms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionSpec {
    Label(String),
    Operation(i32),
}

impl<'a> OpTarget<'a> {
    /// The target's menu labels in menu order (the m8aq `actions`).
    pub(crate) fn actions(&self) -> &[Option<String>] {
        match self {
            OpTarget::Npc(npc) => &npc.actions,
            OpTarget::Player(player) => &player.actor.actions,
            OpTarget::Loc(loc) => &loc.actions,
            OpTarget::GroundItem(ground) => &ground.actions,
            OpTarget::Item(item) => &item.actions,
        }
    }
}
