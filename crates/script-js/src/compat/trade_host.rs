//! The isolate's shop and trade screens as the economy cores'
//! [`TradePages`]: the modals, their headers and buttons, and borrowed
//! views of their interned item rows ([`crate::compat::economy_host`] holds
//! the rest of the lens).

use crate::compat::hunt_host::{item_ref, ObservedPages};
use crate::scene::observed::ItemRow;
use script::economy::scene::TradePages;
use script::hunt::scene::ItemRef;
use std::ops::ControlFlow;

/// Scan `rows` as borrowed item views.
pub(crate) fn each_item(
    rows: Option<&Vec<ItemRow>>,
    f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>,
) {
    for row in rows.into_iter().flatten() {
        if f(item_ref(row)).is_break() {
            break;
        }
    }
}

impl TradePages for ObservedPages<'_> {
    fn shop_open(&self) -> Option<bool> {
        self.0.shop_open()
    }

    fn trade_offer_open(&self) -> Option<bool> {
        self.0.trade_offer_open()
    }

    fn trade_confirm_open(&self) -> Option<bool> {
        self.0.trade_confirm_open()
    }

    fn trade_accept_id(&self) -> Option<i32> {
        self.0.trade_accept_id()
    }

    fn trade_decline_id(&self) -> Option<i32> {
        self.0.trade_decline_id()
    }

    fn trade_partner(&self) -> Option<&str> {
        self.0.trade_partner().map(String::as_str)
    }

    fn count_dialog_open(&self) -> Option<bool> {
        self.0.count_dialog_open()
    }

    fn has_shop_stock(&self) -> bool {
        self.0.shop_stock().is_some()
    }

    fn has_shop_player(&self) -> bool {
        self.0.shop_player().is_some_and(Option::is_some)
    }

    fn for_each_shop_stock(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        each_item(self.0.shop_stock(), f);
    }

    fn for_each_shop_player(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        each_item(self.0.shop_player().and_then(Option::as_ref), f);
    }

    fn for_each_trade_side(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        each_item(self.0.trade_side(), f);
    }

    fn for_each_trade_mine(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        each_item(self.0.trade_mine(), f);
    }

    fn for_each_trade_theirs(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        each_item(self.0.trade_theirs(), f);
    }
}
