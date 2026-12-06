use super::*;

impl GameSnapshot {
    /// NPC views from the last npc rebuild, in `npc_ids` order (not sorted
    /// slots).
    pub fn npcs(&self) -> &[NpcView] {
        &self.npc
    }

    /// Game tick when the latest thieving stun spot-animation packet was
    /// observed. This is an onset hint, not an authoritative lock duration.
    pub fn thieving_stun_tick(&self) -> Option<u32> {
        (self.ingame && self.player.is_some())
            .then_some(self.thieving_stun_tick)
            .flatten()
    }

    /// The local player view from the last player rebuild; `None` before
    /// the first `PLAYER_INFO` decodes one.
    pub fn local_player(&self) -> Option<&LocalPlayerView> {
        self.player.as_ref()
    }

    /// The local actor's current native overhead text. This deliberately
    /// does not fall back to the game-chat ring or another player's bubble.
    pub fn local_overhead_text(&self) -> Option<&str> {
        self.ingame
            .then_some(self.local_overhead_text.as_deref())
            .flatten()
    }

    /// Whether the local player currently has an active positive type-1
    /// combat hit. Fail-closed outside an active session or without a local
    /// player; expires with the hitmark cycle even when player gen is quiet.
    pub fn taking_damage(&self) -> bool {
        self.taking_damage
    }

    /// Remote player views from the last player rebuild, in `player_ids`
    /// order (the local player lives on `local_player()`).
    pub fn players(&self) -> &[PlayerView] {
        &self.players
    }

    /// Projectiles from the latest full snapshot rebuild.
    pub fn projectiles(&self) -> &[ProjectileView] {
        &self.projectiles
    }

    /// Raw local hitmarks from the latest full snapshot rebuild, if a local
    /// player was available during that rebuild.
    pub fn hitmarks(&self) -> Option<&HitmarksView> {
        self.hitmarks.as_ref()
    }

    /// The local player's [`AttackMarks`] from the latest rebuild: the newest
    /// hitmark (any kind), local animation serial, local spot animation
    /// stamp and the newest live projectile aimed at the local player. `None`
    /// without a local player or hit data: the caller then has no baseline
    /// to order marks against.
    pub fn local_attack_marks(&self) -> Option<AttackMarks> {
        let local = self.local_player()?;
        let hits = self.hitmarks()?;
        let hit_stamp = hits.marks.iter().map(|mark| mark.cycle).max().unwrap_or(0);
        let serial = local.animation_update.map_or(0, |update| update.serial);
        let aimed_at_local = ActorTargetView {
            kind: ActorKind::Player,
            index: local.player.index,
        };
        let projectile_start = self
            .projectiles()
            .iter()
            .filter(|projectile| projectile.target == Some(aimed_at_local))
            .map(|projectile| projectile.t1)
            .max()
            .unwrap_or(0);
        Some(AttackMarks::new(
            hit_stamp,
            serial,
            local.player.actor.spot_animation_stamp,
            projectile_start,
        ))
    }

    /// All 25 skill slots from the last stat rebuild.
    pub fn stats(&self) -> &[StatView] {
        &self.stats
    }

    /// Whether every used skill has an exact stat update receipt for this login.
    pub fn stats_ready(&self) -> bool {
        self.stats_ready
    }

    /// The client's varp table from the last varp rebuild, one view per
    /// definition (unset values read 0).
    pub fn varps(&self) -> &[VarpView] {
        &self.varps
    }

    /// Last rebuilt run energy (stat family). `0` until a stat rebuild.
    pub fn runenergy(&self) -> i32 {
        self.runenergy
    }

    /// The world build origin `(x, z)` from the last player-family
    /// rebuild; `None` before any world built.
    pub fn base(&self) -> Option<(i32, i32)> {
        self.base
    }
    /// Last non-empty local path captured from the client pathfinder.
    pub fn last_walk_path_local(&self) -> &[(i32, i32)] {
        &self.last_walk_path_local
    }

    /// The local player's world tile `(x, z, level)` from the last
    /// player-family rebuild.
    pub fn tile(&self) -> Option<(i32, i32, i32)> {
        self.tile
    }

    /// Whether this scene-level tile's zone has completed its revision-289
    /// reset/replay interval in the latest drain.
    pub fn zone_replay_complete(&self, tile: WorldTile) -> bool {
        if !self.ingame || self.scene_state != 2 {
            return false;
        }
        let Some((word, mask)) = scene_zone_bit(&self.scene, tile) else {
            return false;
        };
        self.loc_observation.replay_complete[word] & mask != 0
    }

    /// Whether the scene-level tile falls in the server's current active set:
    /// within three zones of the player and six zones of the build center.
    pub fn tile_in_active_zones(&self, tile: WorldTile) -> bool {
        if !self.ingame || self.scene_state != 2 || scene_zone_bit(&self.scene, tile).is_none() {
            return false;
        }
        let Some((player_x, player_z, player_level)) = self.tile else {
            return false;
        };
        if player_level != tile.level
            || scene_zone_bit(
                &self.scene,
                WorldTile {
                    x: player_x,
                    z: player_z,
                    level: player_level,
                },
            )
            .is_none()
        {
            return false;
        }
        let in_active_axis = |tile: i32, player: i32, base: i32| {
            let tile_zone = i64::from(tile).div_euclid(8);
            let player_zone = i64::from(player).div_euclid(8);
            let center_zone = i64::from(base).div_euclid(8) + 6;
            (tile_zone - player_zone).abs() <= 3 && (tile_zone - center_zone).abs() <= 6
        };
        in_active_axis(tile.x, player_x, self.scene.base_x)
            && in_active_axis(tile.z, player_z, self.scene.base_z)
    }

    /// Whether no queued client change remains for this exact world slot.
    pub fn loc_slot_settled(&self, tile: WorldTile, layer: LocLayer) -> bool {
        !self
            .loc_observation
            .unsettled_slots
            .contains(&(tile, layer))
    }

    /// The local player's slot (`Client.self_slot`) from the last
    /// player-family rebuild; -1 before the first `PLAYER_INFO`.
    pub fn self_slot(&self) -> i32 {
        self.self_slot
    }
}
