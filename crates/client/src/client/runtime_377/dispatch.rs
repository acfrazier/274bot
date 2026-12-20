//! Operation dispatch for revision 377: routes each decoded operation to
//! its domain handler (zone, interface, inventory, actor, misc) and
//! accumulates the render publication.
use super::*;

impl Client {
    /// Apply a fully decoded and validated operation. Returns the render
    /// publication to publish, or `None` when nothing should be published
    /// (rebuild publishes ALL internally; logout returns early).
    pub(super) fn apply_operation_377(&mut self, operation: O<'_>) -> Option<R289Publication> {
        let mut p = R289Publication::default();
        match operation {
            O::Rebuild(rebuild) => {
                self.apply_rebuild_377(rebuild);
                self.bump_all_gens();
                return None;
            }
            O::PlayerInfo(info) => return Some(self.apply_players_377(info)),
            O::NpcInfo(info) => return Some(self.apply_npcs_377(info)),
            O::Zone(frame) => {
                self.apply_zone_377(&frame, &mut p);
            }
            O::Interface(operation) => {
                p.iface = self.apply_interface_377(&operation);
            }
            O::InventoryFull { component, entries } => {
                self.apply_inventory_full_377(component, &entries, &mut p);
            }
            O::InventoryPartial { component, entries } => {
                self.apply_inventory_partial_377(component, &entries, &mut p);
            }
            O::InventoryStopTransmit { component } => {
                self.apply_inventory_stop_377(component, &mut p);
            }
            _ => {
                if let Some(early) = self.apply_misc_377(&operation, &mut p) {
                    return early;
                }
            }
        }
        Some(p)
    }
}
