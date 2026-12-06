use super::*;

impl<'a> ReadContext<'a> {
    /// Inventory item views.
    pub fn inventory(&self) -> &[ItemView] {
        self.0.inventory()
    }

    /// Worn-items views.
    pub fn equipment(&self) -> &[ItemView] {
        self.0.equipment()
    }

    /// The inv tab's slot count.
    pub fn inventory_capacity(&self) -> i32 {
        self.0.inventory_size()
    }

    /// Bank (withdraw) item views.
    pub fn bank(&self) -> &[ItemView] {
        self.0.bank()
    }

    /// Bank-side (deposit) item views.
    pub fn bank_side_items(&self) -> &[ItemView] {
        self.0.bank_side()
    }

    /// The open main modal's withdraw component, -1 while no bank is open.
    pub fn bank_component_id(&self) -> i32 {
        self.0.bank_component_id()
    }

    /// Identity of the current bank open/close session.
    pub fn bank_session_generation(&self) -> u64 {
        self.0.bank_session_generation()
    }

    /// Packet generation of the open bank's item snapshot, distinct from
    /// its open/close session identity. `None` while closed.
    pub fn bank_snapshot_generation(&self) -> Option<u64> {
        self.0.bank_snapshot_generation()
    }

    /// The open puzzle board (identity, slot count, session generation and
    /// the identified widget's rows). `component_id` is -1 when closed.
    pub fn puzzle_board(&self) -> PuzzleBoardView<'_> {
        self.0.puzzle_board()
    }

    /// Whether the current bank component has fresh, transmitting full data.
    pub fn bank_loaded(&self) -> bool {
        self.0.bank_loaded()
    }
}
