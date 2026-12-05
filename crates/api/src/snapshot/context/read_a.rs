use super::*;

impl<'a> ReadContext<'a> {
    pub fn new(snapshot: &'a GameSnapshot) -> Self {
        ReadContext(snapshot)
    }

    /// The game-tick count the snapshot reflects.
    pub fn tick(&self) -> u32 {
        self.0.tick()
    }

    /// Whether the slot is attached to a server connection.
    pub fn attached(&self) -> bool {
        self.0.attached()
    }

    /// `Client.ingame`.
    pub fn ingame(&self) -> bool {
        self.0.ingame()
    }

    /// `Client.scene_state`.
    pub fn scene_state(&self) -> i32 {
        self.0.scene_state()
    }

    /// The local player view.
    pub fn local_player(&self) -> Option<&LocalPlayerView> {
        self.0.local_player()
    }

    pub fn local_overhead_text(&self) -> Option<&str> {
        self.0.local_overhead_text()
    }

    /// Active positive type-1 combat hit on the local player.
    pub fn taking_damage(&self) -> bool {
        self.0.taking_damage()
    }

    /// The local player's slot index.
    pub fn self_slot(&self) -> i32 {
        self.0.self_slot()
    }

    /// All 25 skill slots.
    pub fn stats(&self) -> &[StatView] {
        self.0.stats()
    }

    /// Live NPC views (in `npc_ids` order).
    pub fn npcs(&self) -> &[NpcView] {
        self.0.npcs()
    }

    /// Remote player views (the local player lives on `local_player`).
    pub fn players(&self) -> &[PlayerView] {
        self.0.players()
    }

    /// Placed locs from the last loc rebuild.
    pub fn locs(&self) -> &[LocView] {
        self.0.locs()
    }

    /// Ground-item stacks from the last ground-item rebuild.
    pub fn ground_items(&self) -> &[GroundItemView] {
        self.0.ground_items()
    }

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
}
