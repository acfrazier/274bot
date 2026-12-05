use super::*;

impl GameSnapshot {
    /// Chat history from the last chat rebuild, newest first (ring order).
    pub fn chat_lines(&self) -> &[ChatLineView] {
        &self.chat_lines
    }

    /// The chat modal's BUTTON_OK choices from the last chat-options
    /// rebuild, in walk order.
    pub fn chat_options(&self) -> &[ChatOptionView] {
        &self.chat_options
    }

    /// The chat modal's BUTTON_CONTINUE component (-1 while the pause
    /// button is latched or no chat modal is open).
    pub fn chat_continue_component_id(&self) -> i32 {
        self.chat_continue_component_id
    }

    /// Make-X products from the last make-products rebuild.
    pub fn make_products(&self) -> &[MakeProductView] {
        &self.make_products
    }

    /// Main-modal skill-multi rows from the last main-make rebuild. Empty
    /// while no main modal is open or the open modal has no Make TYPE_INV.
    pub fn main_make(&self) -> &[ItemView] {
        &self.main_make
    }

    /// Quest-journal entries from the last quest-statuses rebuild.
    pub fn quest_statuses(&self) -> &[QuestStatusView] {
        &self.quest_statuses
    }

    /// Whether the native quest-tab root was loaded for the last rebuild.
    pub fn quest_statuses_available(&self) -> bool {
        self.quest_statuses_available
    }

    /// The run-toggle pair from the last controls rebuild.
    pub fn run_controls(&self) -> Option<&ToggleControlsView> {
        self.run_controls.as_ref()
    }

    /// The auto-retaliate toggle pair from the last controls rebuild.
    pub fn retaliate_controls(&self) -> Option<&ToggleControlsView> {
        self.retaliate_controls.as_ref()
    }

    /// The open bank's Note (on) / Item (off) toggle pair; None when the
    /// bank is shut or the buttons are not on the main modal tree.
    pub fn bank_note_controls(&self) -> Option<&ToggleControlsView> {
        self.bank_note_controls.as_ref()
    }

    /// The four open modal roots from the last modals rebuild.
    pub fn modals(&self) -> &ModalView {
        &self.modals
    }

    /// Whether the 289 tutorial pending-text box is showing on this
    /// client's chat (`tut_com_message.is_some()`). True only while a
    /// left click would be consumed to ack it — the panel's getvar drain
    /// clicks exactly then, so the click can never reach the chat menu.
    pub fn tutorial_pending(&self) -> bool {
        self.tutorial_pending
    }

    /// The minimenu entries from the last menu rebuild.
    pub fn menu_entries(&self) -> &[String] {
        &self.menu_entries
    }

    /// The main modal's TYPE_TEXT lines from the last modals rebuild.
    pub fn main_modal_texts(&self) -> &[String] {
        &self.main_modal_texts
    }

    /// The chat modal's TYPE_TEXT lines from the last modals rebuild.
    pub fn chat_modal_texts(&self) -> &[String] {
        &self.chat_modal_texts
    }

    /// The login screen message (`login_mes1` + `login_mes2`) from the
    /// last menu rebuild.
    pub fn login_message(&self) -> &str {
        &self.login_message
    }

    /// Whether the enter-name/amount dialog is up from the last modals
    /// rebuild.
    pub fn count_dialog_open(&self) -> bool {
        self.count_dialog_open
    }

    /// The selected side tab from the last modals rebuild.
    pub fn active_side_tab(&self) -> i32 {
        self.active_side_tab
    }
}
