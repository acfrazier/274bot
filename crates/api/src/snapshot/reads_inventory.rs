use super::*;

impl GameSnapshot {
    /// The inventory view `(obj id, count)` from the last inv rebuild.
    pub fn inv(&self) -> &[(i32, i32)] {
        &self.inv
    }

    /// The stacked count of `id` across inventory slots (0 when absent).
    pub fn inv_count(&self, id: i32) -> i32 {
        self.inv
            .iter()
            .filter(|(oid, _)| *oid == id)
            .map(|(_, n)| *n)
            .sum()
    }

    /// Inventory item views from the last inventory rebuild, in slot
    /// order (the inv tab's TYPE_INV component).
    pub fn inventory(&self) -> &[ItemView] {
        &self.inventory
    }

    /// The inv tab component's slot count from the last inventory rebuild
    /// (the m8aq `inventorySize`); 0 until the inv tab loads.
    pub fn inventory_size(&self) -> i32 {
        self.inventory_size
    }

    /// Latest received packet generation for the inv-tab component, if one
    /// has been observed.
    pub fn inventory_packet_generation(&self) -> Option<u64> {
        self.inventory_packet_generation
    }

    /// Whether the inv-tab component is transmitting and has a full update.
    pub fn inventory_ready(&self) -> bool {
        self.inventory_ready
    }

    /// Worn-items views from the last equipment rebuild, in slot order.
    pub fn equipment(&self) -> &[ItemView] {
        &self.equipment
    }

    /// Whether the worn component has posted its slot data this session;
    /// an observed empty worn set is posted, a pre-login frame is not.
    pub fn equipment_posted(&self) -> bool {
        self.equipment_available
    }

    /// Latest received packet generation for the equipment component, if any.
    pub fn equipment_packet_generation(&self) -> Option<u64> {
        self.equipment_packet_generation
    }
}
