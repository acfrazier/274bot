//! Read-only scene, entity, and content-table views of the adapted `Client`.

use std::sync::Arc;

use client::client::{ClientNpc, ClientPlayer};
use client::config::{Cache, IfType};

use super::Client;

impl Client {
    /// Shared content cache.
    pub fn cache(&self) -> &Arc<Cache> {
        &self.0.cache
    }

    /// Shared interface definitions.
    pub fn ifaces(&self) -> &Arc<Vec<Option<Box<IfType>>>> {
        &self.0.ifaces
    }

    /// World coordinate of the built scene's origin, `(x, z)`.
    pub fn map_build_base(&self) -> (i32, i32) {
        (self.0.map_build_base_x, self.0.map_build_base_z)
    }

    /// Level of the built scene.
    pub fn minused_level(&self) -> i32 {
        self.0.minusedlevel
    }

    /// Wall typecode on scene tile `(x, z)` of `level`, `0` when none.
    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.0.wall_type(level, x, z)
    }

    /// Wall-decoration typecode on scene tile `(x, z)` of `level`, `0` when none.
    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.0.decor_type(level, x, z)
    }

    /// First scenery typecode anchored on scene tile `(x, z)` of `level`, `0` when none.
    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.0.scene_type(level, x, z)
    }

    /// Ground-decoration typecode on scene tile `(x, z)` of `level`, `0` when none.
    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.0.gd_type(level, x, z)
    }

    /// The local player, when placed.
    pub fn local_player(&self) -> Option<&ClientPlayer> {
        self.0.local_player.as_ref()
    }

    /// The remote player in slot `index`.
    pub fn player(&self, index: usize) -> Option<&ClientPlayer> {
        self.0.players.get(index)?.as_deref()
    }

    /// The NPC in slot `index`.
    pub fn npc(&self, index: usize) -> Option<&ClientNpc> {
        self.0.npc.get(index)?.as_deref()
    }

    /// Slot indices of the NPCs active this tick.
    pub fn active_npc_indices(&self) -> &[i32] {
        let count = usize::try_from(self.0.npc_count).unwrap_or(0);
        &self.0.npc_ids[..count.min(self.0.npc_ids.len())]
    }

    /// Experience in skill `stat`.
    pub fn stat_xp(&self, stat: usize) -> Option<i32> {
        self.0.stat_xp.get(stat).copied()
    }

    /// Boosted or drained level in skill `stat`.
    pub fn stat_effective_level(&self, stat: usize) -> Option<i32> {
        self.0.stat_effective_level.get(stat).copied()
    }

    /// Run energy percentage.
    pub fn runenergy(&self) -> i32 {
        self.0.runenergy
    }
}
