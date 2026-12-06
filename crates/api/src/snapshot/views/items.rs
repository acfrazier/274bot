use serde::Serialize;

use crate::obj_names::ItemDefView;

/// A contained item: the obj definition plus the container, the slot
/// position and the interface ops (the m8aq `ItemSnapshot`). `def.id` is
/// the real obj id — iface `link_obj_type` stores `obj_id + 1` (0 empty),
/// so the stored value decodes with a `- 1` (the client's own draw
/// convention; m8aq `readInvComponent`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemView {
    pub def: ItemDefView,
    pub container: ItemContainer,
    pub action_family: ItemActionFamily,
    pub slot: i32,
    pub count: i32,
    pub actions: Vec<Option<String>>,
    pub component_id: i32,
}

/// Which surface the item sits on (the m8aq `ItemContainer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ItemContainer {
    Inventory,
    Equipment,
    Bank,
    BankSide,
    TradeMyOffer,
    TradeTheirOffer,
    TradeSidePack,
    ShopStock,
    /// The shop's own view of the local player's pack (`shop_template_side:inv`,
    /// 3823): the container Sell 1/5/10 read and act on.
    ShopPlayer,
    /// Main-modal skill-multi TYPE_INV (anvil Make-N). Distinct from the
    /// backpack and from chat make-products.
    MainMake,
    Widget,
}

/// Where the item's menu ops come from: held items read the obj def's
/// `iop`, component items read the TYPE_INV iface's own `iop`, and the
/// trade partner's offer exposes no ops (the m8aq `ItemActionFamily`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ItemActionFamily {
    Held,
    Component,
    None,
}

/// One varp-bound component script: an opcode-5 (`IF_VARP`) script with
/// the varp index as its first operand, decoded like the client's own
/// toggle/select arms (and m8aq `widgetVarpBindings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WidgetVarpBindingView {
    pub script_index: i32,
    pub varp: i32,
    pub value: Option<i32>,
    pub comparator: Option<i32>,
}

/// The widget tag (which open root's tree the widget lives in).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WidgetRoot {
    Main,
    Side,
    Chat,
    Tutorial,
}

/// The discriminated-union tag of a widget view (only `Widget` today).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WidgetKind {
    Widget,
}

/// One interface component reachable from an open root, with its derived
/// walk context (accumulated position, parent, root tag).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WidgetView {
    pub kind: WidgetKind,
    pub component_id: i32,
    pub layer_id: i32,
    pub parent_id: i32,
    pub root_component_id: i32,
    pub root: WidgetRoot,
    pub type_: i32,
    pub button_type: i32,
    pub client_code: i32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scroll_height: i32,
    pub scroll_position: i32,
    /// Whether the component has a transmitting inventory with a full packet
    /// generation in the current client session.
    pub inventory_ready: bool,
    pub hidden: bool,
    pub text: Option<String>,
    pub alternate_text: Option<String>,
    pub button_text: Option<String>,
    pub target_verb: Option<String>,
    pub target_base: Option<String>,
    pub target_mask: i32,
    pub model_type: i32,
    pub model_id: i32,
    pub alternate_model_type: i32,
    pub alternate_model_id: i32,
    pub scripts: Option<Vec<Option<Vec<i32>>>>,
    pub script_comparators: Option<Vec<i32>>,
    pub script_operands: Option<Vec<i32>>,
    pub varp_bindings: Vec<WidgetVarpBindingView>,
    pub colour: i32,
    pub actions: Vec<Option<String>>,
    pub items: Vec<ItemView>,
}

/// One side-tab slot: the interface drawn on it and the tab state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SideTabView {
    pub index: i32,
    pub root_component_id: i32,
    pub available: bool,
    pub active: bool,
    pub visible: bool,
    pub widgets: Vec<WidgetView>,
}

/// The open puzzle board observation: the identified piece container (the
/// first depth-first TYPE_INV with `obj_ops` under the main modal), its
/// `link_obj_type` slot count and its rows. `component_id` is `-1` for a
/// closed board (`size` 0, no rows) — a present fact the snapshot posts, not
/// an omitted slot. `items` borrows the identified widget's own rows: the
/// board never copies the world onto the isolate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PuzzleBoardView<'a> {
    pub component_id: i32,
    pub size: i32,
    pub generation: u64,
    pub items: &'a [ItemView],
}
