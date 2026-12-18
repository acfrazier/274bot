//! Revision-selected shop and trade interface identities for snapshot decoding.
//!
//! CONTENT: The selected generated game-data JSON has no interface or widget
//! family for these identities. Revisions 274, 289, and 377 currently share the
//! native decoder values below.
#![warn(missing_docs)]

use crate::domain::ClientRevision;

/// Shop and trade component identities used by the native snapshot decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShopTradeInterfaceIds {
    /// Shop main modal root.
    pub shop_main: i32,
    /// Shop stock inventory container.
    pub shop_stock_inv: i32,
    /// Shop side interface root.
    pub shop_side: i32,
    /// Shop side player inventory container.
    pub shop_side_inv: i32,
    /// Player trade main modal root.
    pub trade_main: i32,
    /// Player trade confirmation modal root.
    pub trade_confirm: i32,
    /// Local player's offer inventory on the trade main screen.
    pub trade_main_inv: i32,
    /// Other player's offer inventory on the trade main screen.
    pub trade_main_other_inv: i32,
    /// Other player's name text on the trade main screen.
    pub trade_main_other_player: i32,
    /// Trade side inventory container.
    pub trade_side_inv: i32,
    /// First local-player confirmation list.
    pub trade_confirm_inv1: i32,
    /// Second local-player confirmation list.
    pub trade_confirm_inv2: i32,
    /// First other-player confirmation list.
    pub trade_confirm_other_inv1: i32,
    /// Second other-player confirmation list.
    pub trade_confirm_other_inv2: i32,
    /// Accept button component on the trade main screen.
    pub trade_accept: i32,
    /// Decline button component on the trade main screen.
    pub trade_decline: i32,
    /// Accept button component on the trade confirmation screen.
    pub trade_confirm_accept: i32,
    /// Decline button component on the trade confirmation screen.
    pub trade_confirm_decline: i32,
}

/// The shop and trade identities shared by revisions 274, 289, and 377.
///
/// CONTENT: `trade.rs2:111-145` selects the confirmation list by offer length;
/// the roots and controls are the existing native decoder identities.
pub const SHOP_TRADE_INTERFACE_IDS: ShopTradeInterfaceIds = ShopTradeInterfaceIds {
    shop_main: 3824,
    shop_stock_inv: 3900,
    shop_side: 3822,
    shop_side_inv: 3823,
    trade_main: 3323,
    trade_confirm: 3443,
    trade_main_inv: 3415,
    trade_main_other_inv: 3416,
    trade_main_other_player: 3417,
    trade_side_inv: 3322,
    trade_confirm_inv1: 3542,
    trade_confirm_inv2: 3538,
    trade_confirm_other_inv1: 3532,
    trade_confirm_other_inv2: 3539,
    trade_accept: 3420,
    trade_decline: 3422,
    trade_confirm_accept: 3546,
    trade_confirm_decline: 3548,
};

/// Return the shop and trade interface identities for `revision`.
///
/// All currently supported revisions use [`SHOP_TRADE_INTERFACE_IDS`]. Keeping
/// the selector revision-aware makes a future revision-specific pack explicit.
pub const fn shop_trade_interface_ids_for(
    revision: ClientRevision,
) -> &'static ShopTradeInterfaceIds {
    match revision {
        ClientRevision::R274 | ClientRevision::R289 | ClientRevision::R377 => {
            &SHOP_TRADE_INTERFACE_IDS
        }
    }
}

#[cfg(test)]
#[path = "interface_ids_tests.rs"]
mod tests;
