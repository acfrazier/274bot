use super::super::*;
use super::inventory::{inv_items, item_view, ItemViewSource};
use super::{advance_gate, inv_dirty_for, inv_move};
use crate::convert::from_client_revision;
use api::snapshot::{shop_trade_interface_ids_for, ShopTradeInterfaceIds};

impl Snap<'_> {
    /// Trade rebuild. The offer screens live at fixed iface ids; component
    /// ids are baked by the packed interface table, so the
    /// reads work whether or not a trade is open (m8aq reads the same
    /// interface identities).
    pub(in crate::snapshot) fn rebuild_trade(&mut self, client: &Client) -> bool {
        let ids = shop_trade_interface_ids_for(from_client_revision(client.revision()));
        let current = self.inv_session_current;
        let move_ = inv_move(&self.trade_gate, client, current);
        let trade_components = [
            ids.trade_main_inv,
            ids.trade_main_other_inv,
            ids.trade_side_inv,
            ids.trade_confirm_inv1,
            ids.trade_confirm_inv2,
            ids.trade_confirm_other_inv1,
            ids.trade_confirm_other_inv2,
        ];
        if !move_.moved {
            return false;
        }
        advance_gate(&mut self.trade_gate, client);
        if !(move_.iface_changed || move_.full || inv_dirty_for(&move_, &trade_components)) {
            return false;
        }
        let my_offer = trade_offer(client, ids.trade_main_inv, ItemContainer::TradeMyOffer);
        let mut their_offer = trade_offer(
            client,
            ids.trade_main_other_inv,
            ItemContainer::TradeTheirOffer,
        );
        their_offer
            .items
            .iter_mut()
            .for_each(|item| item.action_family = ItemActionFamily::None);
        let side_pack =
            inv_items(client, ids.trade_side_inv, ItemContainer::TradeSidePack).unwrap_or_default();
        let (accept_component_id, decline_component_id) = trade_controls(client, ids);
        let confirm_open = client.main_modal_id == ids.trade_confirm;
        let confirm = confirm_open.then(|| {
            Box::new(TradeConfirmView {
                mine: confirm_rows(
                    client,
                    ids.trade_confirm_inv1,
                    ids.trade_confirm_inv2,
                    ItemContainer::TradeMyOffer,
                ),
                theirs: confirm_rows(
                    client,
                    ids.trade_confirm_other_inv1,
                    ids.trade_confirm_other_inv2,
                    ItemContainer::TradeTheirOffer,
                ),
            })
        });
        self.trade = TradeView {
            offer_open: client.main_modal_id == ids.trade_main,
            confirm_open,
            my_offer: my_offer.items,
            their_offer: their_offer.items,
            side_pack,
            partner: trade_partner(client, ids),
            accept_component_id,
            decline_component_id,
            interface_generation: client.gens.iface,
            inventory_generation: client.gens.inv,
            modal_generation: client.main_modal_packet_state().generation,
            session_generation: client.gens.session,
            my_offer_packet_generation: my_offer.packet_generation,
            their_offer_packet_generation: their_offer.packet_generation,
            my_offer_stopped: my_offer.stopped,
            their_offer_stopped: their_offer.stopped,
            my_offer_available: my_offer.available,
            their_offer_available: their_offer.available,
            confirm,
        };
        true
    }

    /// Shop rebuild: the packed shop main modal's stock TYPE_INV plus the
    /// shop side interface's player pack TYPE_INV. Both are empty while the
    /// matching root is not open — never the backpack.
    pub(in crate::snapshot) fn rebuild_shop(&mut self, client: &Client) -> bool {
        let ids = shop_trade_interface_ids_for(from_client_revision(client.revision()));
        let current = self.inv_session_current;
        let move_ = inv_move(&self.shop_gate, client, current);
        let shop_components = [ids.shop_stock_inv, ids.shop_side_inv];
        if !move_.moved {
            return false;
        }
        advance_gate(&mut self.shop_gate, client);
        if !(move_.iface_changed || move_.full || inv_dirty_for(&move_, &shop_components)) {
            return false;
        }
        let open = client.main_modal_id == ids.shop_main;
        let player = (open && client.side_modal_id == ids.shop_side)
            .then(|| inv_items(client, ids.shop_side_inv, ItemContainer::ShopPlayer))
            .flatten();
        self.shop = ShopView {
            open,
            server_closes: client.main_modal_packet_state().close_packets,
            stock: if open {
                inv_items(client, ids.shop_stock_inv, ItemContainer::ShopStock).unwrap_or_default()
            } else {
                Vec::new()
            },
            player: player.clone().unwrap_or_default(),
            player_available: player.is_some(),
        };
        true
    }
}

struct TradeOfferState {
    items: Vec<ItemView>,
    packet_generation: Option<u64>,
    available: bool,
    stopped: bool,
}

fn trade_offer(client: &Client, com_id: i32, container: ItemContainer) -> TradeOfferState {
    let items = inv_items(client, com_id, container);
    let packet_state = client.inventory_packet_state(com_id);
    let available = items.is_some() && packet_state.is_some_and(|state| state.transmitting);
    let stopped = items.is_some() && packet_state.is_some_and(|state| !state.transmitting);
    TradeOfferState {
        items: items.unwrap_or_default(),
        packet_generation: packet_state.map(|state| state.generation),
        available,
        stopped,
    }
}

/// One confirm-screen list: the rows of the `small` component followed by
/// those of the `large` one. The engine fills exactly one of them
/// (`trade.rs2:111-145`), so the other adds nothing. The rows are display
/// only: no action family and no ops, and a list with no rows allocates
/// nothing.
fn confirm_rows(
    client: &Client,
    small: i32,
    large: i32,
    container: ItemContainer,
) -> Vec<ItemView> {
    let mut rows = Vec::new();
    for com_id in [small, large] {
        let Some(com) = client.if_(com_id as usize) else {
            continue;
        };
        let Some(ids) = &com.link_obj_type else {
            continue;
        };
        let n = com.link_obj_number.as_ref().map_or(0, |n| n.len());
        for slot in 0..ids.len().min(n) {
            rows.extend(item_view(ItemViewSource {
                cache: &client.cache,
                com: &com,
                slot,
                container,
                action_family: ItemActionFamily::None,
                actions: Vec::new(),
            }));
        }
    }
    rows
}

fn trade_partner(client: &Client, ids: &ShopTradeInterfaceIds) -> Option<String> {
    let text = client
        .if_(ids.trade_main_other_player as usize)
        .map(|c| c.text.to_string())
        .unwrap_or_default();
    let name = match text.find(':') {
        Some(colon) => text[colon + 1..].trim(),
        None => text.trim(),
    };
    (!name.is_empty()).then(|| name.to_string())
}

fn trade_controls(client: &Client, ids: &ShopTradeInterfaceIds) -> (i32, i32) {
    let (root, accept_id, decline_id) = match client.main_modal_id {
        id if id == ids.trade_confirm => (
            ids.trade_confirm,
            ids.trade_confirm_accept,
            ids.trade_confirm_decline,
        ),
        id if id == ids.trade_main => (ids.trade_main, ids.trade_accept, ids.trade_decline),
        _ => return (-1, -1),
    };
    (
        native_trade_control(client, root, accept_id, ButtonType::BUTTON_OK),
        native_trade_control(client, root, decline_id, ButtonType::BUTTON_CLOSE),
    )
}

fn native_trade_control(client: &Client, root: i32, wanted: i32, button_type: i32) -> i32 {
    let mut queue = vec![root];
    let mut head = 0;
    while head < queue.len() {
        let id = queue[head];
        head += 1;
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        if com.hide {
            continue;
        }
        let children = com.children.as_deref().unwrap_or(&[]);
        for child_id in children {
            let Some(candidate) = client.if_(*child_id as usize) else {
                continue;
            };
            if candidate.id == wanted
                && !candidate.hide
                && candidate.r#type == ComponentType::TYPE_RECT
                && candidate.button_type == button_type
            {
                return candidate.id;
            }
        }
        queue.extend(children.iter().copied());
    }
    -1
}
