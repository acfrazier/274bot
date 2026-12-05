use super::*;

impl GameSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request or release the expensive loc list used by the client-adapter
    /// projection reader. The next loc-family rebuild reflects this setting.
    pub fn set_loc_projection_wanted(&mut self, wanted: bool) {
        self.projection_locs_wanted = wanted;
    }
    /// Offline fixture seed: an in-game frame. Production rebuilds never
    /// call this; readiness getters then observe empty families instead of
    /// treating a disconnected default as an empty world.
    pub fn seed_ingame(&mut self, scene_state: i32) {
        self.ingame = true;
        self.scene_state = scene_state;
    }

    /// Offline fixture seed for the session-relative snapshot tick.
    /// This does not set the raw `PLAYER_INFO` generation used by ordered input.
    pub fn seed_tick(&mut self, tick: u32) {
        self.tick = tick;
    }

    /// Offline fixture seed for the raw Client `PLAYER_INFO` generation.
    ///
    /// This is the ordered-dispatch clock, not the session-relative
    /// [`Self::tick`] or the host's native completion-evidence tick.
    pub fn seed_player_info_generation(&mut self, generation: u64) {
        self.gens.player_info = generation;
    }

    /// Offline fixture seed for a completed world build and its map origin.
    pub fn seed_world(&mut self, world: WorldStateView) {
        self.base = Some((world.map_base_x, world.map_base_z));
        self.world = world;
    }

    /// Offline fixture seed for an observed collision scene.
    pub fn seed_scene(&mut self, scene: SceneView) {
        self.scene = scene;
    }

    /// Offline fixture observation of the decoded player's absolute world tile.
    pub fn seed_tile(&mut self, tile: WorldTile) {
        self.tile = Some((tile.x, tile.z, tile.level));
    }

    /// Offline fixture seed for replay completion and queued loc changes.
    #[cfg(feature = "test-support")]
    pub fn seed_loc_observation(
        &mut self,
        replay_complete: &[WorldTile],
        unsettled: &[(WorldTile, LocLayer)],
    ) {
        self.loc_observation.replay_complete = [0; REPLAY_ZONE_WORDS];
        for &tile in replay_complete {
            if let Some((word, mask)) = scene_zone_bit(&self.scene, tile) {
                self.loc_observation.replay_complete[word] |= mask;
            }
        }
        let slots = &mut self.loc_observation.unsettled_slots;
        slots.clear();
        slots.extend_from_slice(unsettled);
    }

    pub fn seed_quest_statuses(&mut self, rows: Vec<QuestStatusView>, available: bool) {
        self.quest_statuses = rows;
        self.quest_statuses_available = available;
        self.quest_statuses_root = if available { 1 } else { -1 };
        self.observe_login_quest_colours(self.tick > 0);
    }

    /// Arm proof from the first complete quest-list frame of a cold login.
    /// A reconnect must not call this: its server queues can survive.
    pub fn begin_fresh_login_quest_colours(&mut self) {
        self.login_quest_colours.begin_fresh_login();
        self.observe_login_quest_colours(self.tick > 0);
    }

    /// Whether this row was green at that login and has stayed green.
    pub fn quest_green_since_fresh_login(&self, index: usize) -> bool {
        self.ingame && self.quest_statuses_available && self.login_quest_colours.eligible(index)
    }

    pub(super) fn observe_login_quest_colours(&mut self, first_player_info_seen: bool) {
        self.login_quest_colours.observe(
            self.quest_statuses_root,
            &self.quest_statuses,
            self.ingame && first_player_info_seen && self.quest_statuses_available,
        );
    }

    pub fn seed_varps(&mut self, rows: Vec<VarpView>) {
        self.varps = rows;
    }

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
    pub fn seed_transmission_ready(&mut self, inventory: bool, bank_side: bool) {
        self.inventory_ready = inventory;
        self.bank_side_ready = bank_side;
    }
    /// Offline fixture observation of the equipment packet revision.
    pub fn seed_equipment_packet_generation(&mut self, generation: Option<u64>) {
        self.equipment_packet_generation = generation;
    }
}
