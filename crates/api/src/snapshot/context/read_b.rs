use super::*;

impl<'a> ReadContext<'a> {
    /// Identity of the current bank open/close session.
    pub fn bank_session_generation(&self) -> u64 {
        self.0.bank_session_generation()
    }

    /// Packet generation of the open bank's item snapshot, distinct from
    /// its open/close session identity. `None` while closed.
    pub fn bank_snapshot_generation(&self) -> Option<u64> {
        self.0.bank_snapshot_generation()
    }

    /// The open puzzle board (identity, slot count, session generation and
    /// the identified widget's rows). `component_id` is -1 when closed.
    pub fn puzzle_board(&self) -> PuzzleBoardView<'_> {
        self.0.puzzle_board()
    }

    /// Whether the current bank component has fresh, transmitting full data.
    pub fn bank_loaded(&self) -> bool {
        self.0.bank_loaded()
    }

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

    /// Quest-journal entries.
    pub fn quest_statuses(&self) -> &[QuestStatusView] {
        self.0.quest_statuses()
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
}
