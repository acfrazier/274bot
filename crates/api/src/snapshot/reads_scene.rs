use super::*;

impl GameSnapshot {
    /// The session-relative game-tick count: one bump per observed `PLAYER_INFO`
    /// since the session reset. This differs from the raw `gens().player_info`
    /// generation used by ordered dispatch and the host's native evidence tick.
    pub fn tick(&self) -> u32 {
        self.tick
    }

    /// Packet counts, sampled-state coverage, and independent delay evidence
    /// from the latest client drain. No wall interval implies missing ticks.
    pub fn tick_health(&self) -> crate::tick_health::TickHealthReceipt {
        self.tick_health.receipt()
    }

    /// Latest observed tick at which scene loading began or the scene identity changed.
    /// This is an observation time, not the client's collision-grid refresh time.
    pub fn last_scene_rebuild_tick(&self) -> Option<u32> {
        self.last_scene_rebuild_tick
    }

    /// Latest PLAYER_INFO observation that changed an already known server tile.
    /// Render interpolation and scene-only refreshes do not advance this value.
    pub fn last_server_movement_tick(&self) -> Option<u32> {
        self.last_server_movement_tick
    }

    /// `Client.ingame` from the last scene rebuild.
    pub fn ingame(&self) -> bool {
        self.ingame
    }

    /// `Client.scene_state` from the last scene rebuild.
    pub fn scene_state(&self) -> i32 {
        self.scene_state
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

    /// Socket state from the last scene rebuild: whether the slot is
    /// attached to a server connection.
    pub fn attached(&self) -> bool {
        self.attached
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

    /// Placed locs from the last loc rebuild, in scene sweep order (per
    /// tile: wall, ground, ground decoration, wall decoration).
    pub fn locs(&self) -> &[LocView] {
        self.loc.rows()
    }

    pub fn loc_distance(&self, loc: &LocView) -> i32 {
        let origin = self.tile().map(|(x, z, level)| WorldTile::new(x, z, level));
        loc.distance_from(origin)
    }

    /// Ground-object stacks from the last ground-item rebuild.
    pub fn ground_items(&self) -> &[GroundItemView] {
        &self.ground_item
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
}

fn action_is_use_quickly(action: &Option<String>) -> bool {
    action
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(crate::domain::BANK_QUICK_ACTION))
}

#[cfg(test)]
#[path = "reads_scene_tests.rs"]
mod tests;

fn loc_has_use_quickly(loc: &LocView, level: i32) -> bool {
    loc.tile.level == level && loc.actions.iter().any(action_is_use_quickly)
}
