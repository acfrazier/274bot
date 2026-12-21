//! Inventory operation handlers for revision 377: full/partial/stop
//! transmit, with Java capacity and redraw semantics.
use super::*;
use crate::client::packet_377::{InventoryEntry377, InventorySlot377};

fn entry_pair(entry: &InventoryEntry377) -> (i32, i32) {
    (entry.object_plus_one, entry.count)
}

fn slot_triple(slot: &InventorySlot377) -> (i32, i32, i32) {
    (slot.slot, slot.entry.object_plus_one, slot.entry.count)
}

impl Client {
    /// Java: fill the entire object/count arrays from entries, zero the
    /// remainder, redraw, and observe.
    pub(super) fn apply_inventory_full_377(
        &mut self,
        component: i32,
        entries: &[crate::client::packet_377::InventoryEntry377],
        p: &mut R289Publication,
    ) {
        if let Some(inv) = self.ifaces_mut.ensure_mut_if(component as usize, |inv| {
            inv.inv_full_differs(entries.iter().map(entry_pair))
        }) {
            let types = inv
                .link_obj_type
                .as_mut()
                .expect("preflight checked the object array");
            let numbers = inv
                .link_obj_number
                .as_mut()
                .expect("preflight checked the count array");
            let count = entries.len();
            for (slot, entry) in entries.iter().enumerate() {
                types[slot] = entry.object_plus_one;
                numbers[slot] = entry.count;
            }
            types[count..].fill(0);
            numbers[count..].fill(0);
        }
        self.redraw_side = true;
        self.observe_inventory_full(component);
        p.inv = true;
    }

    /// Java: update only the listed slots, redraw, and observe.
    pub(super) fn apply_inventory_partial_377(
        &mut self,
        component: i32,
        entries: &[crate::client::packet_377::InventorySlot377],
        p: &mut R289Publication,
    ) {
        if let Some(inv) = self.ifaces_mut.ensure_mut_if(component as usize, |inv| {
            inv.inv_differs(entries.iter().map(slot_triple))
        }) {
            let types = inv
                .link_obj_type
                .as_mut()
                .expect("preflight checked the object array");
            let numbers = inv
                .link_obj_number
                .as_mut()
                .expect("preflight checked the count array");
            for entry in entries {
                let slot = entry.slot as usize;
                if slot < types.len() {
                    types[slot] = entry.entry.object_plus_one;
                    numbers[slot] = entry.entry.count;
                }
            }
        }
        self.redraw_side = true;
        self.observe_inventory_partial(component);
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_inventory_partial(
            component,
            entries
                .iter()
                .map(|entry| (entry.slot, entry.entry.object_plus_one, entry.entry.count)),
        );
        p.inv = true;
    }

    /// Java Client.java:8414-8424 clears IDs, not quantities.
    pub(super) fn apply_inventory_stop_377(&mut self, component: i32, p: &mut R289Publication) {
        if let Some(inv) = self
            .ifaces_mut
            .ensure_mut_if(component as usize, |inv| !inv.inv_cleared())
        {
            inv.link_obj_type
                .as_mut()
                .expect("preflight checked the object array")
                .fill(0);
        }
        self.observe_inventory_stop(component);
        p.inv = true;
    }
}
