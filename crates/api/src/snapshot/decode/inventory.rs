use super::super::*;
use super::{find_inv_component, item_def_view, track};

impl GameSnapshot {
    /// iface stores `obj_id + 1` (0 = empty), so the view carries the
    /// real obj ids — the same convention as `ItemView.def.id`, the
    /// `ObjNames` table and the evidence/`Proof::Item` consumers.
    pub(in crate::snapshot) fn rebuild_inv(&mut self, client: &Client) -> bool {
        if !track(client.gens.inv, &mut self.gens.inv) {
            return false;
        }
        self.inv_session_current = true;
        self.inv.clear();
        let inv = first_holding_inv_component(client);
        if let Some(inv) = inv {
            if let (Some(ids), Some(counts)) = (&inv.link_obj_type, &inv.link_obj_number) {
                self.inv = ids
                    .iter()
                    .zip(counts)
                    .filter(|(id, _)| **id > 0)
                    .map(|(id, n)| (*id - 1, *n))
                    .collect();
            }
        }
        true
    }

    /// Inventory rebuild: the inv tab's (side tab 3) TYPE_INV component,
    /// with held ops from the obj defs. Gated on the iface + inv gens.
    pub(in crate::snapshot) fn rebuild_inventory(&mut self, client: &Client) -> bool {
        if !self.inventory_gate.moved(client, self.inv_session_current) {
            return false;
        }
        self.inventory.clear();
        self.inventory_packet_generation = None;
        self.inventory_ready = false;
        let Some(inv_id) = tab_inv_component(client, 3) else {
            self.inventory_size = 0;
            return true;
        };
        let state = client.inventory_packet_state(inv_id);
        self.inventory_packet_generation = state.map(|state| state.generation);
        self.inventory_ready =
            state.is_some_and(|state| state.transmitting && state.full_generation > 0);
        let Some(inv) = client.if_(inv_id as usize) else {
            self.inventory_size = 0;
            return true;
        };
        self.inventory_size = inv
            .link_obj_type
            .as_ref()
            .map(|ids| ids.len() as i32)
            .unwrap_or(0);
        let (Some(ids), Some(counts)) = (&inv.link_obj_type, &inv.link_obj_number) else {
            return true;
        };
        for (slot, stored) in ids
            .iter()
            .copied()
            .enumerate()
            .take(ids.len().min(counts.len()))
        {
            if stored <= 0 {
                continue;
            }
            let id = stored - 1;
            let view = item_view(ItemViewSource {
                cache: &client.cache,
                com: &inv,
                slot,
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                actions: cache_held_ops(&client.cache, id),
            });
            if let Some(view) = view {
                self.inventory.push(view);
            }
        }
        true
    }

    /// Equipment rebuild: the worn-items tab's (side tab 4) TYPE_INV
    /// component with its own interface ops.
    pub(in crate::snapshot) fn rebuild_equipment(&mut self, client: &Client) -> bool {
        if !self.equipment_gate.moved(client, self.inv_session_current) {
            return false;
        }
        let equipment_component = tab_inv_component(client, 4);
        self.equipment_packet_generation = equipment_component
            .and_then(|id| client.inventory_packet_state(id))
            .map(|state| state.generation);
        let posted = equipment_component
            .and_then(|id| client.if_(id as usize))
            .is_some_and(|com| match (&com.link_obj_type, &com.link_obj_number) {
                (Some(ids), Some(counts)) => !ids.is_empty() && ids.len() == counts.len(),
                _ => false,
            });
        self.equipment_available = posted;
        self.equipment = if posted {
            tab_inv_component(client, 4)
                .and_then(|id| inv_items(client, id, ItemContainer::Equipment))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        true
    }
}

/// The held-item ops for obj `id`: the type's `iop` padded to five slots
/// with a `Drop` default in the fifth (m8aq `heldOps`). Published for the
/// send-time Held-family view the puzzle-move dispatch builds: a caller
/// that cannot read the obj table sends nothing.
pub fn cache_held_ops(cache: &Cache, id: i32) -> Vec<Option<String>> {
    let mut ops = cache
        .objs
        .get(id as usize)
        .map(|o| o.iop.to_vec())
        .unwrap_or_else(|| vec![None; 5]);
    if ops.len() < 5 {
        ops.resize(5, None);
    }
    if ops[4].is_none() {
        ops[4] = Some("Drop".into());
    }
    ops
}

/// The TYPE_INV component of side tab `tab` (m8aq `findTabInvComponent`):
/// tab 4 (worn items) accepts any TYPE_INV, the other tabs need `obj_ops`.
/// Public so the script shim's inventory post reads the same component
/// the snapshot's inv view reads.
pub fn tab_inv_component(client: &Client, tab: usize) -> Option<i32> {
    let root = client.side_icon.get(tab).copied().unwrap_or(-1);
    if root == -1 {
        return None;
    }
    find_inv_component(client, root, |com| com.obj_ops || tab == 4)
}

/// Whether `com` is a bank's withdraw grid (m8aq `bankItems`): its first
/// interface op withdraws.
pub(in crate::snapshot) fn is_bank_withdraw_grid(com: &IfType) -> bool {
    com.iop[0]
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("withdraw"))
}

/// The items of the iface-table component `com_id` (component ops).
pub(in crate::snapshot) fn inv_items(
    client: &Client,
    com_id: i32,
    container: ItemContainer,
) -> Option<Vec<ItemView>> {
    if com_id < 0 {
        return None;
    }
    let com = client.if_(com_id as usize)?;
    Some(read_inv_component(&client.cache, &com, container))
}

/// Borrowed decode context for one item slot.
pub(in crate::snapshot) struct ItemViewSource<'a> {
    pub(in crate::snapshot) cache: &'a Cache,
    pub(in crate::snapshot) com: &'a IfTypeView<'a>,
    pub(in crate::snapshot) slot: usize,
    pub(in crate::snapshot) container: ItemContainer,
    pub(in crate::snapshot) action_family: ItemActionFamily,
    pub(in crate::snapshot) actions: Vec<Option<String>>,
}

/// One `ItemView` from a stored slot (`link_obj_type` holds `obj_id + 1`,
/// 0 = empty), with the given ops.
pub(in crate::snapshot) fn item_view(source: ItemViewSource<'_>) -> Option<ItemView> {
    let stored = source
        .com
        .link_obj_type
        .as_ref()?
        .get(source.slot)
        .copied()?;
    if stored <= 0 {
        return None;
    }
    let id = stored - 1;
    Some(ItemView {
        def: item_def_view(source.cache, id),
        container: source.container,
        action_family: source.action_family,
        slot: source.slot as i32,
        count: source
            .com
            .link_obj_number
            .as_ref()
            .and_then(|n| n.get(source.slot))
            .copied()
            .unwrap_or(0),
        actions: source.actions,
        component_id: source.com.id,
    })
}

/// The `ItemView`s of a TYPE_INV component's slots (m8aq
/// `readInvComponent`), with ops from the component's own `iop`.
pub(in crate::snapshot) fn read_inv_component(
    cache: &Cache,
    com: &IfTypeView,
    container: ItemContainer,
) -> Vec<ItemView> {
    let mut out = Vec::new();
    let Some(ids) = &com.link_obj_type else {
        return out;
    };
    let n = com.link_obj_number.as_ref().map_or(0, |n| n.len());
    for (slot, stored) in ids.iter().copied().enumerate().take(ids.len().min(n)) {
        if stored <= 0 {
            continue;
        }
        let view = item_view(ItemViewSource {
            cache,
            com,
            slot,
            container,
            action_family: ItemActionFamily::Component,
            actions: com.iop.to_vec(),
        });
        if let Some(view) = view {
            out.push(view);
        }
    }
    out
}

/// The `ItemView`s of a main-modal `obj_ops` TYPE_INV grid whose slot items
/// carry held `Make` ops (`content/scripts/skill_crafting/interfaces/crafting_jewelry.if`).
/// Non-make items (puzzle tiles, plain backpack rows) are omitted.
pub(in crate::snapshot) fn read_main_make_obj_ops(
    cache: &Cache,
    com: &IfTypeView,
) -> Vec<ItemView> {
    let mut out = Vec::new();
    let Some(ids) = &com.link_obj_type else {
        return out;
    };
    let n = com.link_obj_number.as_ref().map_or(0, |n| n.len());
    for (slot, stored) in ids.iter().copied().enumerate().take(ids.len().min(n)) {
        if stored <= 0 {
            continue;
        }
        let actions = cache_held_ops(cache, stored - 1);
        if !actions
            .iter()
            .flatten()
            .any(|op| op.to_ascii_lowercase().starts_with("make"))
        {
            continue;
        }
        if let Some(view) = item_view(ItemViewSource {
            cache,
            com,
            slot,
            container: ItemContainer::MainMake,
            action_family: ItemActionFamily::Held,
            actions,
        }) {
            out.push(view);
        }
    }
    out
}

/// The live inv container: the side-tab-3 TYPE_INV container (the same the
/// `inventory()` family reads); a naive first-TYPE_INV scan can pick an
/// unrelated empty container (a shop/trade modal) and fail the nav
/// `WorldState` gate closed. Tests/stub clients without a side tab fall
/// back to the first TYPE_INV that actually holds decoded slots, else the
/// first TYPE_INV in the table. The bank's withdraw grid is never the
/// backpack: with no side tab bound it would otherwise read the banked
/// objs as carried.
fn first_holding_inv_component(client: &Client) -> Option<IfTypeView<'_>> {
    if let Some(id) = tab_inv_component(client, 3) {
        if let Some(com) = client.if_(id as usize) {
            return Some(com);
        }
    }
    let mut first = None;
    for com in client
        .ifaces_merged()
        .filter(|f| f.r#type == ComponentType::TYPE_INV && !is_bank_withdraw_grid(f))
    {
        if holds_any_slot(&com) {
            return Some(com);
        }
        if first.is_none() {
            first = Some(com);
        }
    }
    first
}

fn holds_any_slot(com: &IfTypeView) -> bool {
    match &com.link_obj_type {
        Some(ids) => ids.iter().any(|id| *id > 0),
        None => false,
    }
}
