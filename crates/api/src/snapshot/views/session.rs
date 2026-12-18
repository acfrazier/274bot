use serde::Serialize;

use super::*;

/// The trade ifaces' state and the four trade containers. Generations stamp the
/// source projection that produced these rows; availability distinguishes an
/// observed container with a transmitting inventory source from an unavailable
/// source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TradeView {
    pub offer_open: bool,
    pub confirm_open: bool,
    pub my_offer: Vec<ItemView>,
    pub their_offer: Vec<ItemView>,
    pub side_pack: Vec<ItemView>,
    pub partner: Option<String>,
    /// Accept button on the open trade root (-1 when absent).
    pub accept_component_id: i32,
    /// Decline button on the open trade root (-1 when absent).
    pub decline_component_id: i32,
    /// Interface generation that produced this cached trade projection.
    pub interface_generation: u64,
    /// Global inventory-family generation at the time this projection was built.
    pub inventory_generation: u64,
    /// Generation of the main-modal open/close packet stream.
    pub modal_generation: u64,
    /// Client session generation that produced this cached projection.
    pub session_generation: u64,
    /// Last inventory-packet generation for the local offer component.
    pub my_offer_packet_generation: Option<u64>,
    /// Last inventory-packet generation for the counterpart offer component.
    pub their_offer_packet_generation: Option<u64>,
    /// Whether the local offer container has a transmitting packet source.
    pub my_offer_available: bool,
    /// Whether the counterpart offer container has a transmitting packet source.
    pub their_offer_available: bool,
    /// An explicit stop-transmit was observed while the local component exists.
    pub my_offer_stopped: bool,
    /// An explicit stop-transmit was observed while the counterpart exists.
    pub their_offer_stopped: bool,
    /// The confirm screen's two lists; `None` unless the confirm screen is the
    /// open main modal. Boxed so a bot that is not at the confirm screen pays
    /// one pointer (8 bytes) and no heap.
    pub confirm: Option<Box<TradeConfirmView>>,
}

impl Default for TradeView {
    fn default() -> Self {
        Self {
            offer_open: false,
            confirm_open: false,
            my_offer: Vec::new(),
            their_offer: Vec::new(),
            side_pack: Vec::new(),
            partner: None,
            accept_component_id: -1,
            decline_component_id: -1,
            interface_generation: 0,
            inventory_generation: 0,
            modal_generation: 0,
            session_generation: 0,
            my_offer_packet_generation: None,
            their_offer_packet_generation: None,
            my_offer_stopped: false,
            their_offer_stopped: false,
            my_offer_available: false,
            their_offer_available: false,
            confirm: None,
        }
    }
}

/// What the confirm screen lists. The engine stops the offer containers at the
/// mutual accept (`trade.rs2:80-86`) and the client empties a stopped
/// container, so these rows are the only record of the agreed trade from then
/// on. Rows carry the container of the offer they mirror
/// ([`ItemContainer::TradeMyOffer`] / [`ItemContainer::TradeTheirOffer`]) and no
/// actions: the confirm screen offers no item operation.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct TradeConfirmView {
    /// The local player's offer (`tradeconfirm:inv1`, 3542, or `inv2`, 3538).
    pub mine: Vec<ItemView>,
    /// The counterpart's offer (`tradeconfirm:otherinv1`, 3532, or
    /// `otherinv2`, 3539).
    pub theirs: Vec<ItemView>,
}

/// The shop main modal's stock container and the shop side interface's
/// player pack (empty while the shop is down).
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct ShopView {
    pub open: bool,
    /// Server `IF_CLOSE` packets received in this session, including closes
    /// received while the shop is already closed.
    pub server_closes: u64,
    pub stock: Vec<ItemView>,
    /// The `shop_template_side:inv` (3823) rows: `Sell` acts here, never on
    /// the stock rows and never on the plain backpack container.
    pub player: Vec<ItemView>,
    /// Whether that side container was decoded at all this rebuild. Distinguishes
    /// an unposted/missing player pack (fail closed) from an empty one.
    pub player_available: bool,
}

/// One chat history line. The ring's index 0 is the newest line;
/// `sequence` is the client's per-message counter (one bump per
/// `add_chat`), so `since(last)` queries see only genuinely new lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatLineView {
    pub type_: i32,
    pub username: Option<String>,
    pub text: String,
    pub sequence: i32,
}

/// One BUTTON_OK choice of the chat modal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatOptionView {
    pub component_id: i32,
    pub text: String,
}

/// One make/smelt button of a make product (`quantity` -1 = "Make X").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MakeButtonView {
    pub quantity: i32,
    pub component_id: i32,
}

/// One make-X product: the obj-model component plus its four buttons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MakeProductView {
    pub object_id: i32,
    pub name: String,
    pub buttons: Vec<MakeButtonView>,
}

/// One quest-journal entry (a TYPE_TEXT row of the quest tab).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuestStatusView {
    pub component_id: i32,
    pub name: String,
    pub colour: i32,
}

/// Coarse quest state represented by the quest-list display colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestListStatus {
    NotStarted,
    InProgress,
    Complete,
    Unknown,
}

impl QuestListStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "notStarted",
            Self::InProgress => "inProgress",
            Self::Complete => "complete",
            Self::Unknown => "unknown",
        }
    }
}

impl QuestStatusView {
    /// Decoded green used by the client for completed quest rows.
    pub const COMPLETE_COLOUR: i32 = 0x00F800;

    /// Resolve only the three display colours documented by the script API.
    pub const fn status(&self) -> QuestListStatus {
        match self.colour {
            0xF80000 => QuestListStatus::NotStarted,
            0xF8F800 => QuestListStatus::InProgress,
            Self::COMPLETE_COLOUR => QuestListStatus::Complete,
            _ => QuestListStatus::Unknown,
        }
    }
}

/// The on/off toggle pair of the player-controls overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ToggleControlsView {
    pub on_component_id: i32,
    pub off_component_id: i32,
}

/// The four open modal/overlay roots (-1 = none).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct ModalView {
    pub main: i32,
    pub side: i32,
    pub chat: i32,
    pub tutorial: i32,
}
