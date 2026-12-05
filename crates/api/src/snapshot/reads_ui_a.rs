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
}
