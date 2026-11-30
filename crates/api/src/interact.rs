//! Kernel interaction: menu presses, walks, login/close/answer sends. The
//! kernel talks to the send-side through [`Driver`] so tests can record
//! calls; the real driver maps to `Client::doAction`/`tryMove`/`out` and
//! never injects a raw opcode that skips ISAAC. A `true` return means the
//! driver accepted the send, not that the server applied it.

use client::client::{Client, MiniMenuAction};
use client::io::ClientRevision;

use crate::prot::Send;
use crate::snapshot::{
    GameSnapshot, GroundItemView, ItemActionFamily, ItemContainer, ItemView, LocView, NpcView,
    PlayerView, ReadContext, SceneView, ToggleControlsView, WidgetView, WorldTile,
};
use std::sync::Arc;

mod driver;
pub use driver::*;
mod approach;
pub use approach::*;
mod native_menu;
pub use native_menu::NativeMenuTarget;

/// Selected, source-proven facts for named server-ordered content operations.
pub mod server_ordered;
// ---------------------------------------------------------------------------
// Wire types. `Interactions` resolves a `WireCommand` from
// a target/action pair, gates it, and returns a `SendResult`; these enums
// only carry the command + refusal shape — the `Driver` calls stay here.
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Interactions orchestration. Above `Driver`: every
// method reads the snapshot, runs the m8aq preconditions (attached/
// ingame/scene/count-dialog), re-checks the target identity, resolves a
// label or operation to a `MiniMenuAction` opcode, and dispatches the
// `WireCommand` through the existing `Driver` calls. The opcode tables
// mirror the m8aq `LiveInteractionDriver` (the client's `MiniMenuAction`
// values); `ActionResolution`/`TargetIdentity` are the `operation_of`/
// `offers_operation`/`still_present` free fns.
// ---------------------------------------------------------------------------

/// The scene-ready state (`scene_state == 2`), the m8aq `SCENE_READY`.
pub const SCENE_READY: i32 = 2;

/// The BUTTON_TARGET button type: the "use widget on target" press arm.
pub const BUTTON_TARGET: i32 = 2;

/// The answer-count ceiling (`i32::MAX`), the m8aq `MAX_COUNT`.
pub const MAX_COUNT: i32 = i32::MAX;

/// How many menu ops a target resolves (the m8aq `MAX_OPERATIONS`).
pub const MAX_OPERATIONS: i32 = 5;

/// The per-kind operation opcode tables (the m8aq `LiveInteractionDriver`
/// `NPC`/`PLAYER`/`LOC`/`OBJ`/`HELD`/`COMPONENT` arrays).
const NPC_OPS: [i32; 5] = [
    MiniMenuAction::OP_NPC1,
    MiniMenuAction::OP_NPC2,
    MiniMenuAction::OP_NPC3,
    MiniMenuAction::OP_NPC4,
    MiniMenuAction::OP_NPC5,
];
const PLAYER_OPS: [i32; 5] = [
    MiniMenuAction::OP_PLAYER1,
    MiniMenuAction::OP_PLAYER2,
    MiniMenuAction::OP_PLAYER3,
    MiniMenuAction::OP_PLAYER4,
    MiniMenuAction::OP_PLAYER5,
];
const LOC_OPS: [i32; 5] = [
    MiniMenuAction::OP_LOC1,
    MiniMenuAction::OP_LOC2,
    MiniMenuAction::OP_LOC3,
    MiniMenuAction::OP_LOC4,
    MiniMenuAction::OP_LOC5,
];
const OBJ_OPS: [i32; 5] = [
    MiniMenuAction::OP_OBJ1,
    MiniMenuAction::OP_OBJ2,
    MiniMenuAction::OP_OBJ3,
    MiniMenuAction::OP_OBJ4,
    MiniMenuAction::OP_OBJ5,
];
const HELD_OPS: [i32; 5] = [
    MiniMenuAction::OP_HELD1,
    MiniMenuAction::OP_HELD2,
    MiniMenuAction::OP_HELD3,
    MiniMenuAction::OP_HELD4,
    MiniMenuAction::OP_HELD5,
];
const COMPONENT_OPS: [i32; 5] = [
    MiniMenuAction::INV_BUTTON1,
    MiniMenuAction::INV_BUTTON2,
    MiniMenuAction::INV_BUTTON3,
    MiniMenuAction::INV_BUTTON4,
    MiniMenuAction::INV_BUTTON5,
];

/// The use-item-on target opcode per kind (the m8aq `USE_ON`).
fn use_on_opcode(target: &OpTarget<'_>) -> i32 {
    match target {
        OpTarget::Npc(_) => MiniMenuAction::USEHELD_ONNPC,
        OpTarget::Player(_) => MiniMenuAction::USEHELD_ONPLAYER,
        OpTarget::Loc(_) => MiniMenuAction::USEHELD_ONLOC,
        OpTarget::GroundItem(_) => MiniMenuAction::USEHELD_ONOBJ,
        OpTarget::Item(_) => MiniMenuAction::USEHELD_ONHELD,
    }
}

/// The use-widget aim opcode per kind (the m8aq `AIM_AT`).
fn aim_at_opcode(target: &OpTarget<'_>) -> i32 {
    match target {
        OpTarget::Npc(_) => MiniMenuAction::TGT_NPC,
        OpTarget::Player(_) => MiniMenuAction::TGT_PLAYER,
        OpTarget::Loc(_) => MiniMenuAction::TGT_LOC,
        OpTarget::GroundItem(_) => MiniMenuAction::TGT_OBJ,
        OpTarget::Item(_) => MiniMenuAction::TGT_HELD,
    }
}

/// The target-mask bit per kind (the m8aq `AIM_BIT`).
fn aim_bit(target: &OpTarget<'_>) -> i32 {
    match target {
        OpTarget::GroundItem(_) => 0x1,
        OpTarget::Npc(_) => 0x2,
        OpTarget::Loc(_) => 0x4,
        OpTarget::Player(_) => 0x8,
        OpTarget::Item(_) => 0x10,
    }
}

/// The button-type → opcode table (the m8aq `BUTTON`).
fn button_opcode(button_type: i32) -> Option<i32> {
    match button_type {
        1 => Some(MiniMenuAction::IF_BUTTON),
        3 => Some(MiniMenuAction::CLOSE_BUTTON),
        4 => Some(MiniMenuAction::TOGGLE_BUTTON),
        5 => Some(MiniMenuAction::SELECT_BUTTON),
        6 => Some(MiniMenuAction::PAUSE_BUTTON),
        _ => None,
    }
}

/// Whether a menu label is a usable action: non-empty after trimming and
/// not the "hidden" slot (the m8aq `usable`).
fn usable(action: Option<&str>) -> bool {
    match action {
        None => false,
        Some(a) => {
            let trimmed = a.trim();
            !trimmed.is_empty() && trimmed.to_lowercase() != "hidden"
        }
    }
}

/// Case- and whitespace-insensitive label equality (the m8aq `matches`
/// string arm; the `Regex` arm is deferred).
fn matches(action: &str, wanted: &str) -> bool {
    action.trim().to_lowercase() == wanted.trim().to_lowercase()
}

/// Resolve `action` to the 1-based operation slot whose menu label
/// matches, scanning in menu order up to [`MAX_OPERATIONS`].
pub fn operation_of(target: &OpTarget<'_>, action: &str) -> Option<i32> {
    let actions = target.actions();
    let limit = actions.len().min(MAX_OPERATIONS as usize);
    for index in 0..limit {
        let candidate = actions.get(index).and_then(|a| a.as_deref());
        if usable(candidate) && matches(candidate.unwrap_or_default(), action) {
            return Some(index as i32 + 1);
        }
    }
    None
}

/// Whether `operation` addresses a usable menu slot of the target.
pub fn offers_operation(target: &OpTarget<'_>, operation: i32) -> bool {
    if !(1..=MAX_OPERATIONS).contains(&operation) {
        return false;
    }
    usable(
        target
            .actions()
            .get((operation - 1) as usize)
            .and_then(|a| a.as_deref()),
    )
}

impl<'a> OpTarget<'a> {
    /// The target's menu labels in menu order (the m8aq `actions`).
    fn actions(&self) -> &[Option<String>] {
        match self {
            OpTarget::Npc(npc) => &npc.actions,
            OpTarget::Player(player) => &player.actor.actions,
            OpTarget::Loc(loc) => &loc.actions,
            OpTarget::GroundItem(ground) => &ground.actions,
            OpTarget::Item(item) => &item.actions,
        }
    }
}

/// A name identity key: trimmed lowercase, `None` stays `None`.
fn canonical_name(name: Option<&str>) -> Option<String> {
    name.map(|n| n.trim().to_lowercase())
}

/// Whether two contained items are the same slot (id + slot + component).
fn same_item_slot(a: &ItemView, b: &ItemView) -> bool {
    a.def.id == b.def.id && a.slot == b.slot && a.component_id == b.component_id
}

/// The container slice an item target's identity is re-checked against.
/// The widget container flattens every widget's item slots (the m8aq
/// `containerOf`; the slice variant avoids allocating).
fn container_items(container: ItemContainer, snapshot: &GameSnapshot) -> &[ItemView] {
    match container {
        ItemContainer::Inventory => snapshot.inventory(),
        ItemContainer::Equipment => snapshot.equipment(),
        ItemContainer::Bank => snapshot.bank(),
        ItemContainer::BankSide => snapshot.bank_side(),
        ItemContainer::TradeMyOffer => &snapshot.trade().my_offer,
        ItemContainer::TradeTheirOffer => &snapshot.trade().their_offer,
        ItemContainer::TradeSidePack => &snapshot.trade().side_pack,
        ItemContainer::ShopStock => &snapshot.shop().stock,
        ItemContainer::ShopPlayer => &snapshot.shop().player,
        ItemContainer::MainMake => snapshot.main_make(),
        ItemContainer::Widget => &[],
    }
}

/// Re-check the target's identity against the snapshot per kind (the
/// m8aq `TargetIdentity.stillPresent`): npc slot + type id, remote
/// player slot + canonical name (never the self slot), loc
/// typecode/layer/tile, ground-item id/tile, item id/slot/component.
pub fn still_present(target: &OpTarget<'_>, snapshot: &GameSnapshot) -> bool {
    match target {
        OpTarget::Npc(npc) => snapshot
            .npcs()
            .iter()
            .any(|v| v.index == npc.index && v.r#type == npc.r#type),
        OpTarget::Player(player) => {
            if player.index as i32 == snapshot.self_slot() {
                return false;
            }
            snapshot.players().iter().any(|v| {
                v.index == player.index
                    && canonical_name(v.actor.name.as_deref())
                        == canonical_name(player.actor.name.as_deref())
            })
        }
        OpTarget::Loc(loc) => snapshot.locs().iter().any(|v| {
            v.typecode == loc.typecode
                && v.layer == loc.layer
                && v.tile.x == loc.tile.x
                && v.tile.z == loc.tile.z
                && v.tile.level == loc.tile.level
        }),
        OpTarget::GroundItem(ground) => snapshot.ground_items().iter().any(|v| {
            v.def.id == ground.def.id
                && v.tile.x == ground.tile.x
                && v.tile.z == ground.tile.z
                && v.tile.level == ground.tile.level
        }),
        OpTarget::Item(item) => match item.container {
            ItemContainer::Widget => snapshot
                .widgets()
                .iter()
                .flat_map(|w| w.items.iter())
                .any(|v| same_item_slot(v, item)),
            container => container_items(container, snapshot)
                .iter()
                .any(|v| same_item_slot(v, item)),
        },
    }
}

/// Whether `tile` falls outside the built scene (the m8aq
/// `outsideScene`).
fn outside_scene(scene: &SceneView, tile: WorldTile) -> bool {
    let lx = tile.x - scene.base_x;
    let lz = tile.z - scene.base_z;
    lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height
}

/// Whether the widget's layer is an open modal root or an available side
/// tab's interface (the m8aq `componentVisible`).
fn component_visible(widget: &WidgetView, snapshot: &GameSnapshot) -> bool {
    let modals = snapshot.modals();
    if widget.layer_id == modals.main
        || widget.layer_id == modals.side
        || widget.layer_id == modals.chat
        || widget.layer_id == modals.tutorial
    {
        return true;
    }
    snapshot
        .side_tabs()
        .iter()
        .any(|tab| tab.available && tab.root_component_id == widget.layer_id)
}

/// How an `Interactions::interact` action is expressed. The `Regex`
/// variant is deferred; `Label` and `Operation` cover the m8aq string/
/// number arms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionSpec {
    Label(String),
    Operation(i32),
}

/// The orchestration layer above [`Driver`]: each method reads the
/// snapshot, runs the preconditions, re-checks the target identity and
/// dispatches the resolved [`WireCommand`] through the `Driver` calls.
/// Holds the snapshot + driver borrows, so callers pass views from the
/// same snapshot the `Interactions` was built with.
pub struct Interactions<'a> {
    snapshot: &'a GameSnapshot,
    driver: &'a mut dyn Driver,
    last_reach: Option<OpReach>,
    approach: Option<ApproachWatch>,
}

impl<'a> Interactions<'a> {
    pub fn new(snapshot: &'a GameSnapshot, driver: &'a mut dyn Driver) -> Self {
        Interactions {
            snapshot,
            driver,
            last_reach: None,
            approach: None,
        }
    }

    /// The reach class of the last world operation this value dispatched or
    /// refused. `None` before one.
    pub fn last_reach(&self) -> Option<OpReach> {
        self.last_reach
    }

    /// The watch armed by the last accepted world operation that needed an
    /// approach ([`OpReach::Routable`], [`OpReach::ApproachScript`] or
    /// [`OpReach::Unknown`]). Taking it
    /// leaves none. The owner feeds it later snapshots.
    pub fn take_approach_watch(&mut self) -> Option<ApproachWatch> {
        self.approach.take()
    }

    /// Forget the last world operation's reach class and any armed watch, so
    /// the next request's facts are not confused with it.
    pub fn clear_reach(&mut self) {
        self.last_reach = None;
        self.approach = None;
    }

    /// Refuse an owned world operation whose target no route can reach and no
    /// approach script can serve: the client would send the operation alone
    /// and the engine would stall silently (see `interact/approach.rs`).
    fn reach_gate(&mut self, target: &OpTarget<'_>) -> Option<SendReason> {
        self.approach = None;
        let reach = op_reach(self.snapshot, target);
        self.last_reach = Some(reach);
        (reach == OpReach::Unreachable).then_some(SendReason::Unreachable)
    }

    /// Arm the stall watch for an accepted operation that must approach.
    fn note_dispatched(&mut self, result: &SendResult<'_>, target: &OpTarget<'_>) {
        if matches!(result, SendResult::Sent { .. })
            && matches!(
                self.last_reach,
                Some(OpReach::Routable | OpReach::ApproachScript | OpReach::Unknown)
            )
        {
            self.approach = ApproachWatch::arm(self.snapshot, target);
        }
    }

    /// Canvas amount-prompt digit/Enter through the existing single-character
    /// chat-branch body. Refuses while unread ring events make consumption
    /// ambiguous. Does not poll the frame, enqueue, or touch `key_held`.
    pub fn apply_amount_key(&mut self, down: bool, key: &str) -> bool {
        let Some(kc) = client::client::lookup(key) else {
            return false;
        };
        if !((48..=57).contains(&kc.ch) || kc.ch == 10) {
            return false;
        }
        if !down {
            return false;
        }
        if self.driver.social_prompt_open() || !self.driver.count_dialog_open() {
            return false;
        }
        if self.driver.unread_keys_pending() {
            return false;
        }
        self.driver.consume_chat_key(kc.ch);
        true
    }

    pub fn interact<'t>(&mut self, target: OpTarget<'t>, action: ActionSpec) -> SendResult<'t> {
        let snapshot = self.snapshot;
        let allow_count_dialog = matches!(
            &target,
            OpTarget::Item(item)
                if item.container == ItemContainer::Bank
                    || item.container == ItemContainer::BankSide
        );
        if let Some(reason) = self.precondition(snapshot, allow_count_dialog) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        let operation = match &action {
            ActionSpec::Operation(n) => offers_operation(&target, *n).then_some(*n),
            ActionSpec::Label(label) => operation_of(&target, label),
        };
        let Some(operation) = operation else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        if let Some(reason) = self.reach_gate(&target) {
            return refuse(snapshot, reason);
        }
        let watched = target.clone();
        let result = self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        );
        self.note_dispatched(&result, &watched);
        result
    }

    /// Wear or wield an inventory item by obj id (the BankBudget
    /// session's arm): resolves the held item, dispatches its own `Wear`
    /// (else `Wield`, else `Equip`) menu op — the frozen shim's
    /// `/wield|wear|equip/i` — with the same preconditions as
    /// [`Interactions::interact`]. Refuses `StaleTarget` when the item is
    /// not held, `InvalidAction` when its menu has none of the three.
    pub fn wear(&mut self, id: i32) -> SendResult<'a> {
        self.wear_at(id, None)
    }

    /// Wear or wield the exact held pack row: `slot` selects one row when
    /// several hold the same obj id, and `None` keeps the first row with
    /// that id. The rest is [`Self::wear`].
    pub fn wear_at(&mut self, id: i32, slot: Option<i32>) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(item) = snapshot
            .inventory()
            .iter()
            .find(|it| it.def.id == id && slot.is_none_or(|slot| it.slot == slot))
        else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let target = OpTarget::Item(item);
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        let operation = operation_of(&target, "Wear")
            .or_else(|| operation_of(&target, "Wield"))
            .or_else(|| operation_of(&target, "Equip"));
        let Some(operation) = operation else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        )
    }

    /// Remove a worn item by obj id: resolves the worn-equipment row (the
    /// worn tab's TYPE_INV component slot) and dispatches that component's
    /// `Remove` op — an INV_BUTTON at the row's id/slot/component — with
    /// the same preconditions as [`Interactions::interact`]. Refuses
    /// `StaleTarget` when the item is not worn, `InvalidAction` when the
    /// worn row's menu has no Remove slot.
    pub fn unequip(&mut self, id: i32) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(item) = snapshot.equipment().iter().find(|it| it.def.id == id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let target = OpTarget::Item(item);
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        let Some(operation) = operation_of(&target, "Remove") else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        )
    }

    pub fn use_item_on<'t>(&mut self, item: &'t ItemView, target: OpTarget<'t>) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if item.container != ItemContainer::Inventory {
            return refuse(snapshot, SendReason::UnsupportedTarget);
        }
        if !still_present(&OpTarget::Item(item), snapshot) {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.reach_gate(&target) {
            return refuse(snapshot, reason);
        }
        let watched = target.clone();
        let result = self.dispatch(
            WireCommand::UseItem {
                select: item,
                target,
            },
            snapshot.tick() as u64,
        );
        self.note_dispatched(&result, &watched);
        result
    }

    pub fn use_widget_on<'t>(
        &mut self,
        widget: &WidgetView,
        target: OpTarget<'t>,
    ) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(widget.component_id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        if live.button_type != BUTTON_TARGET {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        if !component_visible(live, snapshot) {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        }
        if (live.target_mask & aim_bit(&target)) == 0 {
            return refuse(snapshot, SendReason::TargetMaskMismatch);
        }
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.reach_gate(&target) {
            return refuse(snapshot, reason);
        }
        let watched = target.clone();
        let result = self.dispatch(
            WireCommand::UseWidget {
                component_id: live.component_id,
                target,
            },
            snapshot.tick() as u64,
        );
        self.note_dispatched(&result, &watched);
        result
    }

    pub fn press<'t>(&mut self, widget: &WidgetView) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(widget.component_id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        if live.button_type == 0 || live.button_type == BUTTON_TARGET {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        if live.client_code > 0 {
            return refuse(snapshot, SendReason::ClientSideOnly);
        }
        if !component_visible(live, snapshot) {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        }
        self.dispatch(
            WireCommand::Button {
                component_id: live.component_id,
                button_type: live.button_type,
            },
            snapshot.tick() as u64,
        )
    }
    /// Press a server `IF_BUTTON` component exactly, independent of the
    /// component's generic `button_type`. Some content interfaces label
    /// their controls as toggles/selectors while their server script still
    /// listens for `IF_BUTTON` (Duel Arena rules and accept controls).
    pub fn if_button<'t>(&mut self, widget: &WidgetView) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(widget.component_id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        if live.client_code > 0 {
            return refuse(snapshot, SendReason::ClientSideOnly);
        }
        if !component_visible(live, snapshot) {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        }
        self.dispatch(
            WireCommand::Button {
                component_id: live.component_id,
                button_type: 1,
            },
            snapshot.tick() as u64,
        )
    }

    /// Drag one row of the open bank's withdraw grid to `target_slot`
    /// (`INV_BUTTOND`, `interface_bank/scripts/bank.rs2:6-11`). The row must
    /// be the exact posted bank row and the target a slot of that grid.
    pub fn drag_bank_item<'t>(
        &mut self,
        item: &ItemView,
        target_slot: i32,
        insert: bool,
    ) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let component_id = snapshot.bank_component_id();
        if component_id < 0 || item.component_id != component_id {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        let live = snapshot
            .bank()
            .iter()
            .any(|row| row.def.id == item.def.id && row.slot == item.slot);
        if !live {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        if !(0..snapshot.bank_size()).contains(&target_slot) || item.slot == target_slot {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        self.dispatch(
            WireCommand::Drag {
                component_id,
                slot: item.slot,
                target_slot,
                insert,
            },
            snapshot.tick() as u64,
        )
    }

    /// Resume the chat continuation, or a currently visible pause component.
    pub fn continue_dialog<'t>(&mut self, component_id: Option<i32>) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let component_id = if let Some(component_id) = component_id {
            let ctx = ReadContext::new(snapshot);
            let Some(live) = ctx.component(component_id) else {
                return refuse(snapshot, SendReason::StaleTarget);
            };
            if live.button_type != 6 {
                return refuse(snapshot, SendReason::InvalidAction);
            }
            if live.client_code > 0 {
                return refuse(snapshot, SendReason::ClientSideOnly);
            }
            if !component_visible(live, snapshot) {
                return refuse(snapshot, SendReason::ComponentNotVisible);
            }
            let mut ancestor = live;
            for _ in 0..snapshot.widgets().len() {
                if ancestor.hidden {
                    return refuse(snapshot, SendReason::ComponentNotVisible);
                }
                if ancestor.parent_id == -1 {
                    break;
                }
                let Some(parent) = ctx.component(ancestor.parent_id) else {
                    return refuse(snapshot, SendReason::ComponentNotVisible);
                };
                ancestor = parent;
            }
            if ancestor.parent_id != -1 {
                return refuse(snapshot, SendReason::ComponentNotVisible);
            }
            live.component_id
        } else {
            let component_id = snapshot.chat_continue_component_id();
            if component_id == -1 {
                return refuse(snapshot, SendReason::NoContinue);
            }
            component_id
        };
        self.dispatch(
            WireCommand::Continue { component_id },
            snapshot.tick() as u64,
        )
    }
    /// Send a bounded public message through the normal encrypted packet
    /// driver. The client protocol builder rejects text it cannot pack.
    pub fn say_public<'t>(&mut self, text: &str) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        let message: String = text.trim().chars().take(80).collect();
        if message.is_empty() {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        self.dispatch(
            WireCommand::PublicMessage { text: message },
            snapshot.tick() as u64,
        )
    }

    /// Open the nearest scene loc whose actions include `Use-quickly` on
    /// the player's plane. None → fail closed. Never a Banker Talk-to/Bank.
    pub fn open_nearest_booth(&mut self) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some((px, pz, level)) = snapshot.tile() else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let mut nearest = None;
        let mut nearest_distance = i32::MAX;
        let mut ready = None;
        for loc in snapshot.locs().iter().filter(|loc| {
            loc.tile.level == level
                && loc.actions.iter().any(|action| {
                    action
                        .as_deref()
                        .is_some_and(|label| label.eq_ignore_ascii_case("Use-quickly"))
                })
        }) {
            let distance = (loc.tile.x - px).abs().max((loc.tile.z - pz).abs());
            if distance < nearest_distance {
                nearest_distance = distance;
                nearest = Some(loc);
                ready = None;
            }
            if distance == nearest_distance
                && ready.is_none()
                && crate::query::loc_approach::can_operate_from(
                    loc,
                    snapshot.scene(),
                    WorldTile {
                        x: px,
                        z: pz,
                        level,
                    },
                ) == Some(true)
            {
                ready = Some(loc);
            }
        }
        let Some(loc) = ready.or(nearest) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        self.open_booth_at(loc.tile, loc.id)
    }

    /// Open the exact same-plane `Use-quickly` booth identity selected by
    /// the script snapshot. If it vanished or changed actions, refuse rather
    /// than retargeting to whichever booth is nearest at dispatch time.
    pub fn open_booth_at(&mut self, target: WorldTile, expected_id: i32) -> SendResult<'a> {
        self.open_booth_at_matching(target, expected_id, None, "Use-quickly")
    }

    /// Open one exact snapshot-selected loc only when its definition name and
    /// requested operation still match. Named bank access never falls back to
    /// another loc or to `Use-quickly` when the requested operation vanished.
    pub fn open_named_booth_at(
        &mut self,
        target: WorldTile,
        expected_id: i32,
        expected_name: &str,
        expected_action: &str,
    ) -> SendResult<'a> {
        self.open_booth_at_matching(target, expected_id, Some(expected_name), expected_action)
    }

    fn open_booth_at_matching(
        &mut self,
        target: WorldTile,
        expected_id: i32,
        expected_name: Option<&str>,
        expected_action: &str,
    ) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some((px, pz, level)) = snapshot.tile() else {
            return refuse(snapshot, SendReason::OffScene);
        };
        if target.level != level {
            return refuse(snapshot, SendReason::OffScene);
        }
        let Some(loc) = snapshot.locs().iter().find(|loc| {
            loc.tile == target
                && loc.id == expected_id
                && expected_name.is_none_or(|name| {
                    loc.name
                        .as_deref()
                        .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
                })
                && loc.actions.iter().any(|action| {
                    action
                        .as_deref()
                        .is_some_and(|label| label.eq_ignore_ascii_case(expected_action))
                })
        }) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let here = WorldTile {
            x: px,
            z: pz,
            level,
        };
        if crate::query::loc_approach::can_operate_from(loc, snapshot.scene(), here) != Some(true) {
            return refuse(snapshot, SendReason::Unreachable);
        }
        let Some(op) = operation_of(&OpTarget::Loc(loc), expected_action) else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        self.interact(OpTarget::Loc(loc), ActionSpec::Operation(op))
    }

    /// Answer the chat modal's `option`-th choice button (1-based, the
    /// `p_choiceN` option an edge's `option` names — e.g. the cart
    /// driver's "Yes please…" fare choice). Refuses with `NoChoice` when
    /// no such choice is up, `StaleTarget` when the live component is
    /// gone, and the same visibility/pressability checks as [`press`].
    pub fn answer_choice<'t>(&mut self, option: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(choice) = snapshot.chat_options().get((option - 1) as usize) else {
            return refuse(snapshot, SendReason::NoChoice);
        };
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(choice.component_id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        if live.button_type == 0 || live.button_type == BUTTON_TARGET {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        if live.client_code > 0 {
            return refuse(snapshot, SendReason::ClientSideOnly);
        }
        if !component_visible(live, snapshot) {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        }
        self.dispatch(
            WireCommand::Button {
                component_id: live.component_id,
                button_type: live.button_type,
            },
            snapshot.tick() as u64,
        )
    }

    pub fn close_modal<'t>(&mut self) -> SendResult<'t> {
        let snapshot = self.snapshot;
        // CLOSE_BUTTON is the client's path off an enter-amount dialog
        // (`doAction` always drops `dialog_input_open`). Refusing here
        // left Bank.close stuck after Withdraw-X.
        if let Some(reason) = self.precondition(snapshot, true) {
            return refuse(snapshot, reason);
        }
        // An enter-amount prompt opened after `if_close` has no modal root
        // (`apply_p_countdialog` sets only `dialog_input_open`). The engine
        // accepts CLOSE_MODAL then: `closeModal` clears the suspended
        // script's `protect` before it checks the modal state
        // (`Player.ts:760-766`), so a held click that the prompt blocked
        // runs again.
        let modals = snapshot.modals();
        if !snapshot.count_dialog_open()
            && modals.main == -1
            && modals.side == -1
            && modals.chat == -1
            && modals.tutorial == -1
        {
            return refuse(snapshot, SendReason::NoModalOpen);
        }
        self.dispatch(WireCommand::Close, snapshot.tick() as u64)
    }

    pub fn answer_count<'t>(&mut self, value: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, true) {
            return refuse(snapshot, reason);
        }
        if !snapshot.count_dialog_open() {
            return refuse(snapshot, SendReason::NoCountDialog);
        }
        // `i32` cannot exceed `MAX_COUNT`, so the negative check is the
        // whole m8aq `value < 0 || value > MAX_COUNT` gate here.
        if value < 0 {
            return refuse(snapshot, SendReason::InvalidCount);
        }
        self.dispatch(WireCommand::Count { value }, snapshot.tick() as u64)
    }

    /// Press one shop Buy op (`Buy 1`/`Buy 5`/`Buy 10`) on the exact posted
    /// stock row. `chunk` must be a fixed shop amount — the 10/5/1 batching
    /// and the held-count settlement live in the host shop runtime
    /// (`script::shop`), not here. This never selects the `Buy X` menu
    /// entry, so it never answers a count dialog.
    pub fn shop_buy(&mut self, row: ShopRow, chunk: i32) -> SendResult<'a> {
        self.shop_row_op(ItemContainer::ShopStock, row, chunk)
    }

    /// Press one shop Sell op (`Sell 1`/`Sell 5`/`Sell 10`) on the exact
    /// posted row of the shop's player pack (`shop_template_side:inv`,
    /// 3823). Selling never acts on the stock container or the backpack
    /// component.
    pub fn shop_sell(&mut self, row: ShopRow, chunk: i32) -> SendResult<'a> {
        self.shop_row_op(ItemContainer::ShopPlayer, row, chunk)
    }

    /// Press one shop Buy op on the single stock row whose display name is
    /// `name`. A name more than one posted obj shares returns
    /// [`ShopNameError::Ambiguous`] naming every candidate; it never picks
    /// one of them. Other refusals (no open shop, a stale row) stay in the
    /// returned [`SendResult`].
    pub fn shop_buy_by_name(
        &mut self,
        name: &str,
        chunk: i32,
    ) -> Result<SendResult<'a>, ShopNameError> {
        self.shop_name_op(ItemContainer::ShopStock, name, chunk)
    }

    /// Press one shop Sell op on the single player-pack row whose display
    /// name is `name`; ambiguity returns the candidates instead of guessing.
    pub fn shop_sell_by_name(
        &mut self,
        name: &str,
        chunk: i32,
    ) -> Result<SendResult<'a>, ShopNameError> {
        self.shop_name_op(ItemContainer::ShopPlayer, name, chunk)
    }

    /// Resolve a display name in the selected posted shop container, then
    /// act on the exact row. A name that resolves to no row, or to more
    /// than one, is the returned [`ShopNameError`]; every other refusal is
    /// a [`SendResult::Refused`].
    fn shop_name_op(
        &mut self,
        container: ItemContainer,
        name: &str,
        chunk: i32,
    ) -> Result<SendResult<'a>, ShopNameError> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return Ok(refuse(snapshot, reason));
        }
        if !snapshot.shop().open {
            return Ok(refuse(snapshot, SendReason::NoModalOpen));
        }
        let row = shop_row_by_name(snapshot, container, name)?;
        Ok(self.shop_row_op_checked(container, row, chunk))
    }

    /// Act on `row`'s exact posted row. Refuses when the shop or that
    /// container is not posted, when the chunk is not 1/5/10, or when the
    /// row is gone (a stale exact row): no same-name fallback, ever.
    fn shop_row_op(
        &mut self,
        container: ItemContainer,
        row: ShopRow,
        chunk: i32,
    ) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if !snapshot.shop().open {
            return refuse(snapshot, SendReason::NoModalOpen);
        }
        self.shop_row_op_checked(container, row, chunk)
    }

    /// The row-level half of [`Self::shop_row_op`] after its preconditions.
    fn shop_row_op_checked(
        &mut self,
        container: ItemContainer,
        row: ShopRow,
        chunk: i32,
    ) -> SendResult<'a> {
        let snapshot = self.snapshot;
        // iop[0]=Value, iop[1]=Buy/Sell 1, iop[2]=…5, iop[3]=…10.
        let operation = match chunk {
            1 => 2,
            5 => 3,
            10 => 4,
            _ => return refuse(snapshot, SendReason::InvalidCount),
        };
        let rows = match container {
            ItemContainer::ShopPlayer => &snapshot.shop().player,
            _ => &snapshot.shop().stock,
        };
        if rows.is_empty() {
            return refuse(snapshot, SendReason::StaleTarget);
        }
        let Some(item) = rows.iter().find(|it| {
            it.def.id == row.id && it.slot == row.slot && it.component_id == row.component
        }) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let target = OpTarget::Item(item);
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        )
    }

    /// Exact scene walk used by packed-route hops.
    pub fn walk<'t>(&mut self, tile: WorldTile) -> SendResult<'t> {
        self.walk_with_nearest(tile, false)
    }

    /// Frozen `DirectNavigator` scene walk: permit the client's nearest
    /// reachable fallback when `tile` itself is solid.
    pub fn walk_nearest<'t>(&mut self, tile: WorldTile) -> SendResult<'t> {
        self.walk_with_nearest(tile, true)
    }

    fn walk_with_nearest<'t>(&mut self, tile: WorldTile, nearest: bool) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if tile.level != snapshot.scene().level {
            return refuse(snapshot, SendReason::LevelMismatch);
        }
        if outside_scene(snapshot.scene(), tile) {
            return refuse(snapshot, SendReason::OffScene);
        }
        let command = if nearest {
            WireCommand::WalkNearest { tile }
        } else {
            WireCommand::Walk { tile }
        };
        self.dispatch_with(command, snapshot.tick() as u64, SendReason::Unreachable)
    }

    /// Queue only an adjacent cardinal step after a door Open. This bypasses
    /// stale client collision, never server collision. General navigation uses
    /// `walk`; callers must have just opened the door on this crossing.
    pub fn pending_door_step<'t>(&mut self, tile: WorldTile) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if tile.level != snapshot.scene().level {
            return refuse(snapshot, SendReason::LevelMismatch);
        }
        if outside_scene(snapshot.scene(), tile) {
            return refuse(snapshot, SendReason::OffScene);
        }
        let Some((x, z, level)) = snapshot.tile() else {
            return refuse(snapshot, SendReason::Unreachable);
        };
        if level != tile.level || x.abs_diff(tile.x) + z.abs_diff(tile.z) != 1 {
            return refuse(snapshot, SendReason::Unreachable);
        }
        self.dispatch(WireCommand::DoorStep { tile }, snapshot.tick() as u64)
    }

    pub fn click_side_tab<'t>(&mut self, tab: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        if !snapshot.ingame() {
            return refuse(snapshot, SendReason::NotIngame);
        }
        let available = snapshot
            .side_tabs()
            .iter()
            .any(|t| t.index == tab && t.available);
        if !available {
            return refuse(snapshot, SendReason::InvalidTab);
        }
        self.dispatch(WireCommand::SideTab { tab }, snapshot.tick() as u64)
    }

    pub fn login<'t>(&mut self, username: &str, password: &str) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        if snapshot.ingame() {
            return refuse(snapshot, SendReason::AlreadyIngame);
        }
        self.dispatch(
            WireCommand::Login {
                username: username.to_string(),
                password: password.to_string(),
            },
            snapshot.tick() as u64,
        )
    }

    pub fn clear_local_modal<'t>(&mut self, component_id: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        let modals = snapshot.modals();
        if modals.main != component_id
            && modals.side != component_id
            && modals.chat != component_id
            && modals.tutorial != component_id
        {
            return refuse(snapshot, SendReason::NoModalOpen);
        }
        self.dispatch(
            WireCommand::ClearLocalModal { component_id },
            snapshot.tick() as u64,
        )
    }

    pub fn set_run<'t>(&mut self, on: bool) -> SendResult<'t> {
        self.set_toggle(self.snapshot.run_controls().copied(), on)
    }

    pub fn set_retaliate<'t>(&mut self, on: bool) -> SendResult<'t> {
        self.set_toggle(self.snapshot.retaliate_controls().copied(), on)
    }

    /// Press the bank Note (on) / Item (off) toggle on the open main
    /// modal. Refuses when the bank is shut or the toggle pair is absent.
    pub fn set_note_mode<'t>(&mut self, on: bool) -> SendResult<'t> {
        self.set_toggle(self.snapshot.bank_note_controls().copied(), on)
    }

    /// The shared `set_run`/`set_retaliate` arm: precondition, the
    /// toggle pair, the on/off component, then the button press.
    fn set_toggle<'t>(&mut self, controls: Option<ToggleControlsView>, on: bool) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(controls) = controls else {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        };
        let component_id = if on {
            controls.on_component_id
        } else {
            controls.off_component_id
        };
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(component_id) else {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        };
        self.dispatch(
            WireCommand::Button {
                component_id,
                button_type: live.button_type,
            },
            snapshot.tick() as u64,
        )
    }

    /// The m8aq `precondition`: attached, ingame, no open count dialog
    /// (unless `allow_count_dialog`), scene available + ready.
    fn precondition(
        &self,
        snapshot: &GameSnapshot,
        allow_count_dialog: bool,
    ) -> Option<SendReason> {
        if !snapshot.attached() {
            return Some(SendReason::NotAttached);
        }
        if !snapshot.ingame() {
            return Some(SendReason::NotIngame);
        }
        if snapshot.count_dialog_open() && !allow_count_dialog {
            return Some(SendReason::CountDialogOpen);
        }
        if !snapshot.scene().available || snapshot.scene_state() != SCENE_READY {
            return Some(SendReason::SceneUnavailable);
        }
        None
    }

    /// The m8aq `checkTarget`: unsupported item families, tile legality
    /// for tile-addressed targets, then the identity re-check.
    fn check_target(&self, target: &OpTarget<'_>, snapshot: &GameSnapshot) -> Option<SendReason> {
        if let OpTarget::Item(item) = target {
            if item.action_family == ItemActionFamily::None {
                return Some(SendReason::UnsupportedTarget);
            }
        }
        if let OpTarget::Loc(loc) = target {
            if loc.tile.level != snapshot.scene().level {
                return Some(SendReason::LevelMismatch);
            }
            if outside_scene(snapshot.scene(), loc.tile) {
                return Some(SendReason::OffScene);
            }
        }
        if let OpTarget::GroundItem(ground) = target {
            if ground.tile.level != snapshot.scene().level {
                return Some(SendReason::LevelMismatch);
            }
            if outside_scene(snapshot.scene(), ground.tile) {
                return Some(SendReason::OffScene);
            }
        }
        if !still_present(target, snapshot) {
            return Some(SendReason::StaleTarget);
        }
        None
    }

    fn dispatch<'t>(&mut self, command: WireCommand<'t>, tick: u64) -> SendResult<'t> {
        self.dispatch_with(command, tick, SendReason::DriverRejected)
    }

    fn dispatch_with<'t>(
        &mut self,
        command: WireCommand<'t>,
        tick: u64,
        rejected_reason: SendReason,
    ) -> SendResult<'t> {
        let native_target = match &command {
            WireCommand::Op {
                target: OpTarget::Npc(npc),
                operation: 1,
            } if npc
                .actions
                .first()
                .and_then(Option::as_deref)
                .is_some_and(|action| action.eq_ignore_ascii_case("Talk-to"))
                || self.snapshot.npcs().iter().any(|live| {
                    live.index == npc.index
                        && live
                            .actions
                            .first()
                            .and_then(Option::as_deref)
                            .is_some_and(|action| action.eq_ignore_ascii_case("Talk-to"))
                }) =>
            {
                Some(NativeMenuTarget::NpcTalk(npc))
            }
            WireCommand::Button {
                component_id,
                button_type,
            } => self
                .snapshot
                .widgets()
                .iter()
                .find(|widget| {
                    // Chat options also contain Make-X controls. Keep those on the legacy path.
                    // See snapshot/decode.rs:1127-1137,1177-1182.
                    widget.component_id == *component_id
                        && self
                            .snapshot
                            .chat_options()
                            .iter()
                            .any(|option| option.component_id == *component_id)
                        && !self.snapshot.make_products().iter().any(|product| {
                            product
                                .buttons
                                .iter()
                                .any(|button| button.component_id == *component_id)
                        })
                })
                .and_then(|widget| {
                    button_opcode(*button_type)
                        .map(|action| NativeMenuTarget::Component { widget, action })
                }),
            WireCommand::Continue { component_id } => {
                let Some(widget) = self
                    .snapshot
                    .widgets()
                    .iter()
                    .find(|widget| widget.component_id == *component_id)
                else {
                    return SendResult::Refused {
                        tick,
                        reason: SendReason::StaleTarget,
                    };
                };
                Some(NativeMenuTarget::Component {
                    widget,
                    action: MiniMenuAction::PAUSE_BUTTON,
                })
            }
            _ => None,
        };
        if let Some(target) = native_target {
            return match self.driver.dispatch_native_menu(self.snapshot, target) {
                Ok(()) => {
                    self.driver.note_input_activity();
                    SendResult::Sent { tick, command }
                }
                Err(reason) => SendResult::Refused { tick, reason },
            };
        }
        let accepted = self.send_command(&command);
        if accepted {
            if counts_as_input_activity(&command) {
                self.driver.note_input_activity();
            }
            SendResult::Sent { tick, command }
        } else {
            SendResult::Refused {
                tick,
                reason: rejected_reason,
            }
        }
    }

    /// Translate one `WireCommand` into `Driver` calls (the m8aq
    /// `LiveInteractionDriver.dispatch`): op/use/button arms through
    /// `set_menu`/`do_action`, walk through `try_move`, close/side-tab
    /// through the client-local `doAction`/`click_side_tab` arms, count/
    /// login through the `Send`/`Driver` primitives.
    fn send_command(&mut self, command: &WireCommand<'_>) -> bool {
        match command {
            WireCommand::Op { target, operation } => {
                let Some(opcode) = opcode_for(target, *operation) else {
                    return false;
                };
                self.fire(target, opcode)
            }
            WireCommand::UseItem { select, target } => {
                if !self.menu_action(
                    MiniMenuAction::USEHELD_START,
                    select.def.id,
                    select.slot,
                    select.component_id,
                ) {
                    return false;
                }
                if self.fire(target, use_on_opcode(target)) {
                    return true;
                }
                self.menu_action(MiniMenuAction::CANCEL, 0, 0, 0);
                false
            }
            WireCommand::UseWidget {
                component_id,
                target,
            } => {
                if !self.menu_action(MiniMenuAction::TGT_BUTTON, 0, 0, *component_id) {
                    return false;
                }
                if self.fire(target, aim_at_opcode(target)) {
                    return true;
                }
                self.menu_action(MiniMenuAction::CANCEL, 0, 0, 0);
                false
            }
            WireCommand::Button {
                component_id,
                button_type,
            } => {
                let Some(opcode) = button_opcode(*button_type) else {
                    return false;
                };
                self.menu_action(opcode, 0, 0, *component_id)
            }
            // Continuations are dispatched only through current native rows.
            WireCommand::Continue { .. } => false,
            // The m8aq `close`/`clear-local-modal` arms dispatch
            // CLOSE_BUTTON, so `Client::close_modal()` runs — it clears
            // the client's local modal ids AND writes CLOSE_MODAL.
            WireCommand::Close | WireCommand::ClearLocalModal { .. } => {
                self.menu_action(MiniMenuAction::CLOSE_BUTTON, 0, 0, 0)
            }
            WireCommand::Count { value } => answer_count(&mut *self.driver, *value),
            WireCommand::Walk { tile } => walk(&mut *self.driver, tile.x, tile.z),
            WireCommand::WalkNearest { tile } => {
                driver::walk_nearest(&mut *self.driver, tile.x, tile.z)
            }
            WireCommand::PublicMessage { text } => self.driver.send_public_message(text),
            WireCommand::DoorStep { tile } => self.driver.send_pending_door_step(tile.x, tile.z),
            WireCommand::Drag {
                component_id,
                slot,
                target_slot,
                insert,
            } => Send::inv_buttond(*component_id, *slot, *target_slot, *insert)
                .and_then(|send| self.driver.send_packet(&send))
                .is_ok(),
            WireCommand::SideTab { tab } => self.driver.click_side_tab(*tab),
            WireCommand::Login { username, password } => {
                login(&mut *self.driver, username, password, false)
            }
        }
    }

    /// `set_menu(0, ...)` + `do_action(0)` (the m8aq `menuAction`).
    fn menu_action(&mut self, action: i32, a: i32, b: i32, c: i32) -> bool {
        self.driver.set_menu(0, action, a, b, c);
        self.driver.do_action(0)
    }

    /// Dispatch `opcode` at a target. The menu params match the client's
    /// `doAction` arms (npc/player slot, item id/slot/component, loc/
    /// ground-item scene coords with the packed typecode or obj id),
    /// mirroring the m8aq `LiveInteractionDriver.fire`.
    fn fire(&mut self, target: &OpTarget<'_>, opcode: i32) -> bool {
        match target {
            OpTarget::Npc(npc) => self.menu_action(opcode, npc.index as i32, 0, 0),
            OpTarget::Player(player) => self.menu_action(opcode, player.index as i32, 0, 0),
            OpTarget::Item(item) => {
                self.menu_action(opcode, item.def.id, item.slot, item.component_id)
            }
            OpTarget::Loc(loc) => {
                let (lx, lz) = self.scene_coords(loc.tile);
                if !self.in_scene(loc.tile.level, lx, lz) {
                    return false;
                }
                self.menu_action(opcode, loc.typecode, lx, lz)
            }
            OpTarget::GroundItem(ground) => {
                let (lx, lz) = self.scene_coords(ground.tile);
                if !self.in_scene(ground.tile.level, lx, lz) {
                    return false;
                }
                self.menu_action(opcode, ground.def.id, lx, lz)
            }
        }
    }

    /// The absolute tile translated through the driver's build base into
    /// scene coordinates.
    fn scene_coords(&self, tile: WorldTile) -> (i32, i32) {
        let (bx, bz) = self.driver.build_base();
        (tile.x - bx, tile.z - bz)
    }

    /// The driver-side scene guard for tile-addressed dispatches (the
    /// m8aq `fire` re-check): level + bounds against the snapshot scene.
    fn in_scene(&self, level: i32, lx: i32, lz: i32) -> bool {
        let scene = self.snapshot.scene();
        if !scene.available || level != scene.level {
            return false;
        }
        lx >= 0 && lz >= 0 && lx < scene.width && lz < scene.height
    }
}

/// Resolve `name` in the selected posted shop container to exactly one row.
///
/// The match is the display name (trimmed, ASCII case-folded), the same
/// leniency the old name-only ops had. The result is a [`ShopRow`] identity,
/// never a guess: a name two posted objs share is
/// [`ShopNameError::Ambiguous`] with every candidate named.
pub fn shop_row_by_name(
    snapshot: &GameSnapshot,
    container: ItemContainer,
    name: &str,
) -> Result<ShopRow, ShopNameError> {
    let rows = match container {
        ItemContainer::ShopPlayer => &snapshot.shop().player,
        _ => &snapshot.shop().stock,
    };
    let wanted = name.trim().to_lowercase();
    let candidates: Vec<ShopCandidate> = rows
        .iter()
        .filter(|it| {
            it.def
                .name
                .as_deref()
                .is_some_and(|n| n.trim().to_lowercase() == wanted)
        })
        .map(|it| ShopCandidate {
            id: it.def.id,
            name: it.def.name.clone().unwrap_or_default(),
            slot: it.slot,
            component: it.component_id,
        })
        .collect();
    match candidates.as_slice() {
        [] => Err(ShopNameError::NoMatch),
        [only] => Ok(ShopRow {
            id: only.id,
            slot: only.slot,
            component: only.component,
        }),
        many => Err(ShopNameError::Ambiguous(many.into())),
    }
}

/// Resolve one held pack row by exact obj id. `slot` selects one row when
/// several hold the same obj; `None` keeps the first row with that id.
///
/// The selector is the obj identity, never the display name: an id (or
/// id/slot pair) no held row matches is [`PackNameError::NoMatch`].
pub fn pack_row_by_id(
    snapshot: &GameSnapshot,
    id: i32,
    slot: Option<i32>,
) -> Result<PackRow, PackNameError> {
    snapshot
        .inventory()
        .iter()
        .find(|it| it.def.id == id && slot.is_none_or(|slot| it.slot == slot))
        .map(|it| PackRow {
            id: it.def.id,
            slot: it.slot,
        })
        .ok_or(PackNameError::NoMatch)
}

/// Resolve `name` in the local player's pack to exactly one held obj.
///
/// The match is the display name (trimmed, ASCII case-folded). A name two
/// held objs share is [`PackNameError::Ambiguous`] with every candidate
/// named; a name none has is [`PackNameError::NoMatch`]. Several rows of
/// the same obj id are one candidate, and its first row names the slot.
pub fn pack_row_by_name(snapshot: &GameSnapshot, name: &str) -> Result<PackRow, PackNameError> {
    let wanted = name.trim().to_lowercase();
    let mut candidates: Vec<PackCandidate> = Vec::new();
    for item in snapshot.inventory().iter() {
        let named = item
            .def
            .name
            .as_deref()
            .is_some_and(|n| n.trim().to_lowercase() == wanted);
        if named
            && !candidates
                .iter()
                .any(|candidate| candidate.id == item.def.id)
        {
            candidates.push(PackCandidate {
                id: item.def.id,
                name: item.def.name.clone().unwrap_or_default(),
                slot: item.slot,
            });
        }
    }
    match candidates.as_slice() {
        [] => Err(PackNameError::NoMatch),
        [only] => Ok(PackRow {
            id: only.id,
            slot: only.slot,
        }),
        many => Err(PackNameError::Ambiguous(many.into())),
    }
}

/// Wire `Interactions` over the same snapshot + driver pair (the m8aq
/// `createInteractions`; the Settle wiring lands with the settle task).
pub fn create_interactions<'a>(
    snapshot: &'a GameSnapshot,
    driver: &'a mut dyn Driver,
) -> Interactions<'a> {
    Interactions::new(snapshot, driver)
}

/// A `Refused` result at the snapshot's tick (the m8aq `refuse`).
fn refuse<'t>(snapshot: &GameSnapshot, reason: SendReason) -> SendResult<'t> {
    SendResult::Refused {
        tick: snapshot.tick() as u64,
        reason,
    }
}

/// Packet-class user events (OPNPC/walk/button/close/count/etc). Local tab
/// flips, login handshakes, cheats, keepalives, and refused sends are not.
fn counts_as_input_activity(command: &WireCommand<'_>) -> bool {
    match command {
        WireCommand::Op { .. }
        | WireCommand::UseItem { .. }
        | WireCommand::UseWidget { .. }
        | WireCommand::Button { .. }
        | WireCommand::Continue { .. }
        | WireCommand::Close
        | WireCommand::ClearLocalModal { .. }
        | WireCommand::Count { .. }
        | WireCommand::Walk { .. }
        | WireCommand::WalkNearest { .. }
        | WireCommand::DoorStep { .. }
        | WireCommand::PublicMessage { .. }
        | WireCommand::Drag { .. } => true,
        WireCommand::SideTab { .. } | WireCommand::Login { .. } => false,
    }
}

/// The per-kind operation opcode for a 1..=MAX_OPERATIONS slot (the m8aq
/// `opcodeFor`).
fn opcode_for(target: &OpTarget<'_>, operation: i32) -> Option<i32> {
    if !(1..=MAX_OPERATIONS).contains(&operation) {
        return None;
    }
    let table: &[i32; 5] = match target {
        OpTarget::Npc(_) => &NPC_OPS,
        OpTarget::Player(_) => &PLAYER_OPS,
        OpTarget::Loc(_) => &LOC_OPS,
        OpTarget::GroundItem(_) => &OBJ_OPS,
        OpTarget::Item(item) => match item.action_family {
            ItemActionFamily::Held => &HELD_OPS,
            ItemActionFamily::Component => &COMPONENT_OPS,
            ItemActionFamily::None => return None,
        },
    };
    Some(table[(operation - 1) as usize])
}
