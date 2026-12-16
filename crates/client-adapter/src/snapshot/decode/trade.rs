use super::super::*;
use super::inventory::{inv_items, item_view, ItemViewSource};

/// The 274 shop iface ids (the packed `interface.order` allocation):
/// shop_template 3824 (main modal), shop_template:inv 3900 (stock),
/// shop_template_side 3822 (side modal) and shop_template_side:inv 3823
/// (the shop's player pack — the Sell 1/5/10 container).
const SHOPMAIN: i32 = 3824;
const SHOP_STOCK_INV: i32 = 3900;
const SHOP_SIDE: i32 = 3822;
const SHOP_SIDE_INV: i32 = 3823;

/// The 274 trade iface ids (the packed `interface.order` allocation):
/// trademain 3323 (offer screen), tradeconfirm 3443, trademain:inv 3415,
/// trademain:otherinv 3416, trademain:otherplayer 3417, tradeside:inv
/// 3322. The m8aq adapter reads the same hardcoded ids.
const TRADEMAIN: i32 = 3323;
const TRADECONFIRM: i32 = 3443;
const TRADEMAIN_INV: i32 = 3415;
const TRADEMAIN_OTHER_INV: i32 = 3416;
const TRADEMAIN_OTHER_PLAYER: i32 = 3417;
const TRADESIDE_INV: i32 = 3322;
/// The confirm screen's four lists (`interface.pack:3543, 3539, 3533, 3540`).
/// `trade.rs2:111-145` transmits each offer to `inv1`/`otherinv1` when it
/// holds fewer than 14 items and to `inv2`/`otherinv2` otherwise.
const TRADECONFIRM_INV1: i32 = 3542;
const TRADECONFIRM_INV2: i32 = 3538;
const TRADECONFIRM_OTHER_INV1: i32 = 3532;
const TRADECONFIRM_OTHER_INV2: i32 = 3539;

impl Snap<'_> {
    /// Trade rebuild. The offer screens live at fixed iface ids; component
    /// ids are baked by the packed interface table, so the
    /// reads work whether or not a trade is open (m8aq reads the same
    /// hardcoded ids).
    pub(in crate::snapshot) fn rebuild_trade(&mut self, client: &Client) -> bool {
        let current = self.inv_session_current;
        if !super::gate_moved(&mut self.trade_gate, client, current) {
            return false;
        }
        let my_offer = trade_offer(client, TRADEMAIN_INV, ItemContainer::TradeMyOffer);
        let mut their_offer =
            trade_offer(client, TRADEMAIN_OTHER_INV, ItemContainer::TradeTheirOffer);
        their_offer
            .items
            .iter_mut()
            .for_each(|item| item.action_family = ItemActionFamily::None);
        let side_pack =
            inv_items(client, TRADESIDE_INV, ItemContainer::TradeSidePack).unwrap_or_default();
        let (accept_component_id, decline_component_id) = trade_controls(client);
        let confirm_open = client.main_modal_id == TRADECONFIRM;
        let confirm = confirm_open.then(|| {
            Box::new(TradeConfirmView {
                mine: confirm_rows(
                    client,
                    TRADECONFIRM_INV1,
                    TRADECONFIRM_INV2,
                    ItemContainer::TradeMyOffer,
                ),
                theirs: confirm_rows(
                    client,
                    TRADECONFIRM_OTHER_INV1,
                    TRADECONFIRM_OTHER_INV2,
                    ItemContainer::TradeTheirOffer,
                ),
            })
        });
        self.trade = TradeView {
            offer_open: client.main_modal_id == TRADEMAIN,
            confirm_open,
            my_offer: my_offer.items,
            their_offer: their_offer.items,
            side_pack,
            partner: trade_partner(client),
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
        let current = self.inv_session_current;
        if !super::gate_moved(&mut self.shop_gate, client, current) {
            return false;
        }
        let open = client.main_modal_id == SHOPMAIN;
        let player = (open && client.side_modal_id == SHOP_SIDE)
            .then(|| inv_items(client, SHOP_SIDE_INV, ItemContainer::ShopPlayer))
            .flatten();
        self.shop = ShopView {
            open,
            server_closes: client.main_modal_packet_state().close_packets,
            stock: if open {
                inv_items(client, SHOP_STOCK_INV, ItemContainer::ShopStock).unwrap_or_default()
            } else {
                Vec::new()
            },
            player: player.clone().unwrap_or_default(),
            player_available: player.is_some(),
        };
        true
    }
}

/// One offer container's items plus the packet facts the trade view needs.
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

/// The trade partner's name: the `otherplayer` label ("Trading With: X")
/// with the prefix stripped and whitespace trimmed (m8aq
/// `normalizeTradePartner`); `None` for an empty label.
fn trade_partner(client: &Client) -> Option<String> {
    let text = client
        .if_(TRADEMAIN_OTHER_PLAYER as usize)
        .map(|c| c.text.to_string())
        .unwrap_or_default();
    let name = match text.find(':') {
        Some(colon) => text[colon + 1..].trim(),
        None => text.trim(),
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// The Accept / Decline controls on the open trade root (`TRADEMAIN` or
/// `TRADECONFIRM`), discovered by walking the modal tree. The packed native
/// interfaces put the label in a non-clickable TYPE_TEXT sibling next to the
/// actual button, so the label itself must never be published as the target.
fn trade_controls(client: &Client) -> (i32, i32) {
    let (root, accept_id, decline_id) = match client.main_modal_id {
        TRADECONFIRM => (TRADECONFIRM, 3546, 3548),
        TRADEMAIN => (TRADEMAIN, 3420, 3422),
        _ => return (-1, -1),
    };
    (
        native_trade_control(client, root, accept_id, ButtonType::BUTTON_OK),
        native_trade_control(client, root, decline_id, ButtonType::BUTTON_CLOSE),
    )
}

/// Validate one canonical packed trade control. The numeric identity is part
/// of the native interface contract; labels are separate TYPE_TEXT siblings
/// and therefore cannot identify a replacement button. Walking the tree with
/// visibility state also rejects controls hidden by any ancestor.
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
