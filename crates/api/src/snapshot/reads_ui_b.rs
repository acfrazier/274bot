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

    /// The most recent chat line from the last chat rebuild.
    pub fn chat(&self) -> Option<&str> {
        self.chat.as_deref()
    }

    /// `Client.ingame` from the last scene rebuild.
    pub fn ingame(&self) -> bool {
        self.ingame
    }

    /// `Client.scene_state` from the last scene rebuild.
    pub fn scene_state(&self) -> i32 {
        self.scene_state
    }

    /// Socket state from the last scene rebuild: whether the slot is
    /// attached to a server connection.
    pub fn attached(&self) -> bool {
        self.attached
    }

    /// Placed locs from the last loc rebuild, in scene sweep order (per
    /// tile: wall, ground, ground decoration, wall decoration).
    pub fn locs(&self) -> &[LocView] {
        &self.loc
    }

    /// The nearest scene loc whose actions include `Use-quickly` on the
    /// player's plane. None when off-scene or no booth on the plane.
    pub fn nearest_use_quickly_booth(&self) -> Option<&LocView> {
        let (px, pz, level) = self.tile()?;
        self.locs()
            .iter()
            .filter(|loc| loc_has_use_quickly(loc, level))
            .min_by_key(|loc| (loc.tile.x - px).abs().max((loc.tile.z - pz).abs()))
    }

    /// Ground-object stacks from the last ground-item rebuild.
    pub fn ground_items(&self) -> &[GroundItemView] {
        &self.ground_item
    }

    /// The built scene (base, level, collision flags) from the last scene
    /// rebuild; the default is "no scene available".
    pub fn scene(&self) -> &SceneView {
        &self.scene
    }
    /// Bounded native-only projection inputs for ClientAdapter readers.
    pub fn projection_scene(&self) -> &ProjectionSceneView {
        &self.projection_scene
    }

    /// The client's world scalars from the last world rebuild.
    pub fn world(&self) -> &WorldStateView {
        &self.world
    }

    /// The camera state from the last camera rebuild.
    pub fn camera(&self) -> &CameraView {
        &self.camera
    }

    /// The minimap flag from the last map-flag rebuild; `None` while no
    /// flag is set.
    pub fn map_flag(&self) -> Option<&MapFlagView> {
        self.map_flag.as_ref()
    }

    /// The current normalized coordinate hint, absent for other hint kinds
    /// and outside an active game session.
    pub fn hint_tile(&self) -> Option<&HintTileView> {
        self.ingame.then_some(self.hint_tile.as_ref()).flatten()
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
}

fn action_is_use_quickly(action: &Option<String>) -> bool {
    action
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("Use-quickly"))
}

fn loc_has_use_quickly(loc: &LocView, level: i32) -> bool {
    loc.tile.level == level && loc.actions.iter().any(action_is_use_quickly)
}
