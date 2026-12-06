use super::*;

/// The inventory and bank-side transmission readiness an offline fixture
/// observes.
pub struct TransmissionReadiness {
    pub inventory: bool,
    pub bank_side: bool,
}

impl GameSnapshot {
    /// Offline fixture seed for inventory rows.
    pub fn seed_inventory(&mut self, rows: Vec<ItemView>, size: i32) {
        self.inv = rows
            .iter()
            .filter(|item| item.def.id >= 0)
            .map(|item| (item.def.id, item.count))
            .collect();
        self.inventory = rows;
        self.inventory_size = size;
    }

    /// Offline fixture seed for the `(obj id, count)` inventory view that
    /// `inv()` and `inv_count()` read.
    pub fn seed_inv(&mut self, rows: Vec<(i32, i32)>) {
        self.inv = rows;
    }

    /// Offline fixture observation of main-inventory and bank-side packet revisions.
    pub fn seed_inventory_packet_generations(&mut self, main: Option<u64>, side: Option<u64>) {
        self.inventory_packet_generation = main;
        self.bank_side_packet_generation = side;
    }

    /// Offline fixture observation of inventory and bank-side transmission readiness.
    pub fn seed_transmission_ready(&mut self, readiness: TransmissionReadiness) {
        self.inventory_ready = readiness.inventory;
        self.bank_side_ready = readiness.bank_side;
    }

    /// Offline fixture observation of the equipment packet revision.
    pub fn seed_equipment_packet_generation(&mut self, generation: Option<u64>) {
        self.equipment_packet_generation = generation;
    }

    pub fn seed_equipment(&mut self, rows: Vec<ItemView>) {
        self.equipment = rows;
        self.equipment_available = true;
    }

    pub fn seed_stats(&mut self, rows: Vec<StatView>) {
        self.stats = rows;
    }
}
