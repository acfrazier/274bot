use super::*;

impl<'a> ReadContext<'a> {
    /// The full chat ring, newest first (the snapshot's `chat()` head
    /// accessor stays the single most recent line).
    pub fn chat(&self) -> &[ChatLineView] {
        self.0.chat_lines()
    }

    /// The chat modal's BUTTON_OK choices.
    pub fn chat_options(&self) -> &[ChatOptionView] {
        self.0.chat_options()
    }

    /// The chat modal's BUTTON_CONTINUE component, -1 while latched or
    /// no chat modal is open.
    pub fn chat_continue_component_id(&self) -> i32 {
        self.0.chat_continue_component_id()
    }

    /// Make/smelt products.
    pub fn make_products(&self) -> &[MakeProductView] {
        self.0.make_products()
    }

    /// Main-modal skill-multi rows (anvil Make-N).
    pub fn main_make(&self) -> &[ItemView] {
        self.0.main_make()
    }

    /// Widgets of the open roots' trees.
    pub fn widgets(&self) -> &[WidgetView] {
        self.0.widgets()
    }

    /// All 14 side-tab slots.
    pub fn side_tabs(&self) -> &[SideTabView] {
        self.0.side_tabs()
    }

    /// The widget with `component_id` among the open roots' trees and the
    /// side tabs; `None` when it is not part of an open widget.
    pub fn component(&self, component_id: i32) -> Option<&WidgetView> {
        self.0
            .widgets()
            .iter()
            .chain(self.0.side_tabs().iter().flat_map(|tab| tab.widgets.iter()))
            .find(|w| w.component_id == component_id)
    }

    /// The client's varp table.
    pub fn varps(&self) -> &[VarpView] {
        self.0.varps()
    }

    /// The client's world scalars.
    pub fn world(&self) -> &WorldStateView {
        self.0.world()
    }

    /// The built scene (collision grid).
    pub fn scene(&self) -> &SceneView {
        self.0.scene()
    }

    /// The camera state.
    pub fn camera(&self) -> &CameraView {
        self.0.camera()
    }

    /// The minimap flag from the last map-flag rebuild.
    pub fn map_flag(&self) -> Option<&MapFlagView> {
        self.0.map_flag()
    }

    pub fn hint_tile(&self) -> Option<&HintTileView> {
        self.0.hint_tile()
    }

    /// The trade offer screen's own items.
    pub fn trade_my_offer(&self) -> &[ItemView] {
        &self.0.trade().my_offer
    }

    /// The trade partner's offered items.
    pub fn trade_their_offer(&self) -> &[ItemView] {
        &self.0.trade().their_offer
    }

    /// The side pack of tradeables.
    pub fn trade_side_pack(&self) -> &[ItemView] {
        &self.0.trade().side_pack
    }

    /// The open shop modal's stock (empty while the shop is down).
    pub fn shop(&self) -> &ShopView {
        self.0.shop()
    }

    /// The four open modal roots.
    pub fn modals(&self) -> &ModalView {
        self.0.modals()
    }

    /// Whether the enter-name/amount dialog is up.
    pub fn count_dialog_open(&self) -> bool {
        self.0.count_dialog_open()
    }

    /// The selected side tab.
    pub fn active_side_tab(&self) -> i32 {
        self.0.active_side_tab()
    }

    /// The login screen message.
    pub fn login_message(&self) -> &str {
        self.0.login_message()
    }

    /// The minimenu entries.
    pub fn menu_entries(&self) -> &[String] {
        self.0.menu_entries()
    }

    /// The main modal's TYPE_TEXT lines.
    pub fn main_modal_texts(&self) -> &[String] {
        self.0.main_modal_texts()
    }

    /// The chat modal's TYPE_TEXT lines.
    pub fn chat_modal_texts(&self) -> &[String] {
        self.0.chat_modal_texts()
    }
}
