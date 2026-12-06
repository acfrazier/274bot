use serde::Serialize;

use super::*;

/// A typed minimenu operation. Option numbers are one-based, matching the
/// cache-declared action slots rather than the client’s wire opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MenuOperation {
    Cancel,
    Walk,
    LocOption(u8),
    LocExamine,
    LocTarget,
    UseItemOnLoc,
    NpcOption(u8),
    NpcExamine,
    NpcTarget,
    UseItemOnNpc,
    GroundItemOption(u8),
    GroundItemExamine,
    GroundItemTarget,
    UseItemOnGroundItem,
    PlayerOption(u8),
    AcceptDuelRequest,
    AcceptTradeRequest,
    PlayerTarget,
    UseItemOnPlayer,
    InventoryOption(u8),
    InventoryExamine,
    InventoryTarget,
    UseItemOnInventory,
    InventoryButton(u8),
    InterfaceButton,
    TargetButton,
    CloseButton,
    ToggleButton,
    SelectButton,
    PauseButton,
    UseHeldStart,
    ReportAbuse,
    FriendListAdd,
    IgnoreListAdd,
    FriendListDelete,
    IgnoreListDelete,
    PrivateMessage,
    Unknown(i32),
}

/// The target identity carried by one current client minimenu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MenuTargetView {
    Npc {
        index: i32,
        type_id: Option<i32>,
    },
    Player {
        index: i32,
    },
    Loc {
        typecode: i32,
        x: i32,
        z: i32,
    },
    GroundItem {
        id: i32,
        x: i32,
        z: i32,
    },
    InventoryItem {
        id: i32,
        slot: i32,
        component_id: i32,
    },
    Component {
        id: i32,
    },
    CursorPosition {
        x: i32,
        y: i32,
    },
    None,
    Raw([i32; 3]),
}

/// One read-only, allocation-free view of a current minimenu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MenuEntryView {
    pub operation: MenuOperation,
    pub target: MenuTargetView,
    pub priority: bool,
}

/// Stable target identity selector for a structured menu-entry query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuTargetSelector {
    NpcType(i32),
    NpcIndex(i32),
    PlayerIndex(i32),
    Loc {
        typecode: i32,
        x: i32,
        z: i32,
    },
    GroundItem {
        id: i32,
        x: i32,
        z: i32,
    },
    InventoryItem {
        id: i32,
        slot: i32,
        component_id: i32,
    },
    Component(i32),
    CursorPosition {
        x: i32,
        y: i32,
    },
    NoTarget,
    Raw([i32; 3]),
}

impl MenuTargetSelector {
    fn matches(self, target: MenuTargetView) -> bool {
        match (self, target) {
            (
                Self::NpcType(expected),
                MenuTargetView::Npc {
                    type_id: Some(actual),
                    ..
                },
            ) => expected == actual,
            (Self::NpcIndex(expected), MenuTargetView::Npc { index, .. }) => expected == index,
            (Self::PlayerIndex(expected), MenuTargetView::Player { index }) => expected == index,
            (
                Self::Loc {
                    typecode: expected_typecode,
                    x: expected_x,
                    z: expected_z,
                },
                MenuTargetView::Loc { typecode, x, z },
            ) => (expected_typecode, expected_x, expected_z) == (typecode, x, z),
            (
                Self::GroundItem {
                    id: expected_id,
                    x: expected_x,
                    z: expected_z,
                },
                MenuTargetView::GroundItem { id, x, z },
            ) => (expected_id, expected_x, expected_z) == (id, x, z),
            (selector, other) => selector.matches_rest(other),
        }
    }

    fn matches_rest(self, other: MenuTargetView) -> bool {
        match (self, other) {
            (
                Self::InventoryItem {
                    id: expected_id,
                    slot: expected_slot,
                    component_id: expected_component_id,
                },
                MenuTargetView::InventoryItem {
                    id,
                    slot,
                    component_id,
                },
            ) => (expected_id, expected_slot, expected_component_id) == (id, slot, component_id),
            (Self::Component(expected), MenuTargetView::Component { id }) => expected == id,
            (
                Self::CursorPosition {
                    x: expected_x,
                    y: expected_y,
                },
                MenuTargetView::CursorPosition { x, y },
            ) => (expected_x, expected_y) == (x, y),
            (Self::NoTarget, MenuTargetView::None) => true,
            (Self::Raw(expected), MenuTargetView::Raw(actual)) => expected == actual,
            _ => false,
        }
    }
}

/// Exact typed operation and target selector for an observation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuEntryQuery {
    pub operation: MenuOperation,
    pub target: MenuTargetSelector,
}

impl MenuEntryQuery {
    /// Returns whether this entry has the query's exact operation and target identity.
    pub fn matches(self, entry: MenuEntryView) -> bool {
        self.operation == entry.operation && self.target.matches(entry.target)
    }
}

/// The kind of entity an actor is facing (`ActorTargetView::kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ActorKind {
    Npc,
    Player,
}

/// A resolved `face_entity`: the entity kind and slot index an actor is
/// facing, or `None` when not facing anyone. Slots are the client's own
/// (`npc`/`players` table indexes), decoded like `entity_face` in
/// `client.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ActorTargetView {
    pub kind: ActorKind,
    pub index: usize,
}

/// One explicitly selected native actor slot. A slot is not a persistent spawn ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ActorSelector {
    /// The current session's local player.
    LocalPlayer,
    /// A remote player in the currently published player-ID prefix.
    Player(usize),
    /// An NPC in the currently published NPC-ID prefix.
    Npc(usize),
}

/// Native public-chat colour and effect codes, without revision-specific interpretation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ActorChatStyle {
    /// The client's decoded colour code.
    pub colour: i32,
    /// The client's decoded effect code.
    pub effect: i32,
}

/// Borrowed, selected-actor facts at one client cycle, not a packet-gated cache.
/// Text and names borrow the client. Reading this view neither sends nor allocates.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ActorObservationView<'a> {
    /// The requested actor.
    pub actor: ActorSelector,
    /// The client's resolved slot index.
    pub index: usize,
    /// The client connection generation.
    pub session: u64,
    /// The client loop cycle that supplied these facts, not a server tick.
    pub source_cycle: i32,
    /// The current name, when available.
    pub name: Option<&'a str>,
    /// The NPC definition ID, absent for players.
    pub npc_type: Option<usize>,
    /// The rendered position.
    pub tile: WorldTile,
    /// The network path-head position.
    pub network: WorldTile,
    /// The primary sequence ID.
    pub animation: i32,
    /// The primary sequence frame.
    pub animation_frame: i32,
    /// The pose sequence ID.
    pub pose_animation: i32,
    /// The native chat style, which can remain after the text expires.
    pub chat_style: ActorChatStyle,
    /// The native overhead bubble, never a chat-ring fallback.
    pub overhead_text: Option<&'a str>,
    /// Remaining native client cycles. Zero means expired, not actor disappearance.
    pub remaining_cycles: i32,
}

/// The shared actor view every entity-family view embeds (the m8aq
/// `ActorSnapshot`): name/actions plus the entity's live pose state.
#[derive(Debug, Clone, Serialize)]
pub struct ActorView {
    pub name: Option<String>,
    pub actions: Vec<Option<String>>,
    pub tile: WorldTile,
    pub distance: i32,
    pub animation: i32,
    /// The current primary-sequence frame; unlike `animation`, resets on
    /// a restarted sequence with the same id.
    pub animation_frame: i32,
    pub pose_animation: i32,
    pub orientation: i32,
    pub target_orientation: i32,
    pub overhead_text: Option<String>,
    pub spot_animation: i32,
    /// Packet cycle for the most recent spot-animation onset.
    pub spot_animation_stamp: i32,
    pub health: i32,
    pub total_health: i32,
    pub face_entity: i32,
    pub target: Option<ActorTargetView>,
    pub moving: bool,
    pub running: bool,
    pub in_combat: bool,
}
