//! Read-only interface, modal, minimenu, and chat views of the adapted `Client`.

use client::config::if_type::IfTypeView;

use super::Client;

impl Client {
    /// Merged view of interface component `id`.
    pub fn if_(&self, id: usize) -> Option<IfTypeView<'_>> {
        self.0.if_(id)
    }

    /// Open main modal interface, `-1` when none.
    pub fn main_modal_id(&self) -> i32 {
        self.0.main_modal_id
    }

    /// Open side modal interface, `-1` when none.
    pub fn side_modal_id(&self) -> i32 {
        self.0.side_modal_id
    }

    /// Open chat modal interface, `-1` when none.
    pub fn chat_modal_id(&self) -> i32 {
        self.0.chat_modal_id
    }

    /// Open fullscreen interface, `-1` when none.
    pub fn fullscreen_interface_id(&self) -> i32 {
        self.0.fullscreen_interface_id()
    }

    /// Welcome-screen interface sent at login.
    pub fn welcome_interface_id(&self) -> i32 {
        self.0.welcome_interface_id
    }

    /// Whether the right-click minimenu is open.
    pub fn is_menu_open(&self) -> bool {
        self.0.is_menu_open
    }

    /// Area the open minimenu was raised in.
    pub fn menu_area(&self) -> i32 {
        self.0.menu_area
    }

    /// Minimenu row under applet coordinate `(x, y)`.
    pub fn menu_option_at(&self, x: i32, y: i32) -> Option<i32> {
        self.0.menu_option_at(x, y)
    }

    /// Action of minimenu row `row`.
    pub fn menu_action(&self, row: usize) -> Option<i32> {
        self.0.menu_action.get(row).copied()
    }

    /// Newest chat line.
    pub fn latest_chat_text(&self) -> &str {
        &self.0.chat_text[0]
    }

    /// Chat message sequence number.
    pub fn chat_seq(&self) -> u64 {
        self.0.chat_seq
    }
}
