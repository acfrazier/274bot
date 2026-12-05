use super::*;

impl<'a> ReadContext<'a> {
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

    /// The run toggle pair.
    pub fn run_controls(&self) -> Option<&ToggleControlsView> {
        self.0.run_controls()
    }

    /// The auto-retaliate toggle pair.
    pub fn retaliate_controls(&self) -> Option<&ToggleControlsView> {
        self.0.retaliate_controls()
    }

    pub fn bank_note_controls(&self) -> Option<&ToggleControlsView> {
        self.0.bank_note_controls()
    }

    /// The local player's world tile — the canonical route-based tile
    /// (`base + route head`) with the scene level; `None` before the
    /// first `PLAYER_INFO`.
    pub fn world_tile(&self) -> Option<WorldTile> {
        self.0.tile().map(|(x, z, level)| WorldTile { x, z, level })
    }

    /// The value of varp `index` (0 when unset).
    pub fn varp(&self, index: i32) -> i32 {
        self.0
            .varps()
            .iter()
            .find(|v| v.index == index)
            .map(|v| v.value)
            .unwrap_or(0)
    }

    /// The TYPE_INV slot views of `component_id`, empty when the
    /// component is not an open widget (or holds no items).
    pub fn component_items(&self, component_id: i32) -> &[ItemView] {
        self.component(component_id)
            .map(|w| w.items.as_slice())
            .unwrap_or(&[])
    }

    /// The widget's text, `None` when the component is not an open widget
    /// or has no text.
    pub fn component_text(&self, component_id: i32) -> Option<&str> {
        self.component(component_id).and_then(|w| w.text.as_deref())
    }

    /// The obj-model id of `component_id` (model type 4), `None`
    /// otherwise.
    pub fn component_model_obj_id(&self, component_id: i32) -> Option<i32> {
        self.component(component_id)
            .filter(|w| w.model_type == 4)
            .map(|w| w.model_id)
    }

    /// The root component drawn on side tab `tab`, -1 when unbound.
    pub fn side_tab_interface(&self, tab: i32) -> i32 {
        self.0
            .side_tabs()
            .iter()
            .find(|t| t.index == tab)
            .map(|t| t.root_component_id)
            .unwrap_or(-1)
    }
}
