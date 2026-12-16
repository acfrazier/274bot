use super::super::*;
use super::actors::{
    actor_view, decode_projectile_target, local_player_taking_damage, ActorViewSource, NpcSlot,
};
use super::{
    entity_network_tile, entity_world_tile, local_world_tile, player_weapon,
    projectile_source_tile, track, write_row,
};
use client::client::ClientPlayer;

impl Snap<'_> {
    pub(in crate::snapshot) fn rebuild_stat(&mut self, client: &Client) -> bool {
        if !track(client.gens.stat, &mut self.gens.stat) {
            return false;
        }
        self.runenergy = client.runenergy;
        self.stats.truncate(Skill::count);
        for i in 0..Skill::count {
            write_row(&mut self.stats, i, |row| stat_view(client, i, row));
        }
        self.stats_ready = false;
        true
    }

    /// Varp-family rebuild: the whole `Client.var` table, one view per
    /// definition (unset entries read 0), gated on the varp gen.
    pub(in crate::snapshot) fn rebuild_varps(&mut self, client: &Client) -> bool {
        if !track(client.gens.varp, &mut self.gens.varp) {
            return false;
        }
        self.varps.clear();
        self.varps
            .extend((0..client.cache.varps.len()).map(|i| VarpView {
                index: i as i32,
                value: client.var.get(i).copied().unwrap_or(0),
            }));
        true
    }

    /// Player-family rebuild: the scene origin, the local player's world
    /// tile (base + route head), the `LocalPlayerView`, and the remote
    /// `players` list. `REBUILD_NORMAL` bumps every gen, so a new world
    /// origin re-arms this too. Only `PLAYER_INFO` packet generations
    /// advance the game tick; other player-family invalidations only refresh
    /// the view.
    pub(in crate::snapshot) fn rebuild_player(
        &mut self,
        client: &Client,
        player_info_ticks: u64,
    ) -> bool {
        if !self.family_observed(client, Family::Player) {
            return false;
        }
        if !track(client.gens.player, &mut self.gens.player) {
            return false;
        }
        self.players_available = true;
        if player_info_ticks != 0 {
            self.tick = self.tick.wrapping_add(player_info_ticks as u32);
        }
        self.note_thieving_stun(client);
        self.self_slot = client.self_slot;
        let base = (client.map_build_base_x, client.map_build_base_z);
        if client.ingame && self.base.is_some_and(|previous| previous != base) {
            self.last_scene_rebuild_tick = Some(self.tick);
        }
        self.base = Some(base);
        let tile = local_player_tile(client, base);
        self.note_server_movement(client, player_info_ticks, tile);
        self.tile = tile;
        self.player = local_player_view(client, base, self.player.as_mut());
        remote_player_views(client, base, &mut self.players);
        self.refresh_scene_distances(client);
        true
    }

    /// Refresh native observations that may change without a packet-family
    /// generation. Clone the overhead string only when its value changes.
    pub(in crate::snapshot) fn refresh_native_facts(&mut self, client: &Client) {
        if !client.try_move_path.is_empty()
            && self.last_walk_path_local.as_slice() != client.try_move_path.as_slice()
        {
            self.last_walk_path_local.clone_from(&client.try_move_path);
        }
        self.note_overhead_text(client);
        self.hint_tile = (client.ingame && client.hint_type == 2).then_some(HintTileView {
            x: client.hint_tile_x,
            z: client.hint_tile_z,
            level: client.minusedlevel,
        });
        self.taking_damage = local_player_taking_damage(client);
        self.active_side_tab = client.active_icon;
        self.hitmarks = hitmarks_view(client);
        self.projectiles.clear();
        if client.ingame && client.self_slot >= 0 {
            self.refresh_projectiles(client);
        }
    }

    /// Refresh cached spatial distances only when the local origin moves.
    /// Definitions, actions and vector allocations stay put.
    fn refresh_scene_distances(&mut self, client: &Client) {
        let origin = local_world_tile(client);
        if origin == self.scene_distance_tile {
            return;
        }
        self.scene_distance_tile = origin;
        let Some((lx, lz)) = origin else {
            return;
        };
        self.refresh_loc_distances(client, (lx, lz));
        for item in &mut self.ground_item {
            item.distance = item
                .tile
                .chebyshev_xz(WorldTile::new(lx, lz, item.tile.level));
        }
    }

    pub(in crate::snapshot) fn rebuild_npcs(&mut self, client: &Client) -> bool {
        let morph_changed = client.revision() == client::io::ClientRevision::R377
            && track(client.gens.varp, &mut self.npc_varp_gen);
        let moved = track(client.gens.npc, &mut self.gens.npc);
        if !moved && !morph_changed {
            return false;
        }
        self.gens.npc_info = client.gens.npc_info;
        let base = (client.map_build_base_x, client.map_build_base_z);
        let level = client.minusedlevel;
        let local_tile = local_world_tile(client);
        let mut rows = 0;
        for i in 0..client.npc_count as usize {
            let index = client.npc_ids[i] as usize;
            if let Some(npc) = client.npc.get(index).and_then(|n| n.as_ref()) {
                let tile = entity_world_tile(&npc.entity, base, level);
                let distance = local_tile
                    .map(|(lx, lz)| tile.chebyshev_xz(WorldTile::new(lx, lz, tile.level)))
                    .unwrap_or(0);
                let slot = NpcSlot {
                    index,
                    npc,
                    base,
                    level,
                    distance,
                    loop_cycle: client.loop_cycle,
                    client,
                };
                write_row(&mut self.npc, rows, |row| {
                    super::actors::npc_view_from_slot(slot, row)
                });
                rows += 1;
            }
        }
        self.npc.truncate(rows);
        true
    }

    fn note_thieving_stun(&mut self, client: &Client) {
        if !client.ingame || client.local_player.is_none() {
            self.thieving_stun_tick = None;
            self.thieving_stun_stamp = None;
        } else if let Some(player) = client.local_player.as_ref() {
            if player.spotanim_id == 245
                && self.thieving_stun_stamp != Some(player.spotanim_last_cycle)
            {
                self.thieving_stun_tick = Some(self.tick);
                self.thieving_stun_stamp = Some(player.spotanim_last_cycle);
            }
        }
    }

    fn note_server_movement(
        &mut self,
        client: &Client,
        player_info_ticks: u64,
        tile: Option<(i32, i32, i32)>,
    ) {
        if !client.ingame || tile.is_none() {
            self.last_server_movement_tick = None;
        } else if player_info_ticks != 0 && self.tile.is_some() && self.tile != tile {
            self.last_server_movement_tick = Some(self.tick);
        }
    }

    fn note_overhead_text(&mut self, client: &Client) {
        let local_overhead_text = client
            .ingame
            .then(|| client.local_player.as_ref()?.entity.chat_message.as_deref())
            .flatten();
        if self.local_overhead_text.as_deref() != local_overhead_text {
            self.local_overhead_text = local_overhead_text.map(str::to_owned);
        }
    }

    fn refresh_projectiles(&mut self, client: &Client) {
        let base = (client.map_build_base_x, client.map_build_base_z);
        let local_slot = client.self_slot as usize;
        let local_tile = local_world_tile(client);
        for incoming in [true, false] {
            if self.projectiles.len() >= MAX_PROJECTILES_PER_SNAPSHOT {
                break;
            }
            client.projectiles.for_each(|projectile| {
                if self.projectiles.len() >= MAX_PROJECTILES_PER_SNAPSHOT {
                    return;
                }
                let target = decode_projectile_target(projectile.target);
                let targets_local = matches!(
                    target,
                    Some(target) if target.kind == ActorKind::Player && target.index == local_slot
                );
                if targets_local != incoming {
                    return;
                }
                let src = projectile_source_tile(
                    projectile.src_x,
                    projectile.src_z,
                    projectile.level,
                    base,
                );
                if !incoming
                    && (target.is_none()
                        || Some((src.x, src.z)) != local_tile
                        || src.level != client.minusedlevel)
                {
                    return;
                }
                self.projectiles.push(ProjectileView {
                    spotanim: projectile.spotanim,
                    level: projectile.level,
                    src,
                    target,
                    t1: projectile.t1,
                    t2: projectile.t2,
                });
            });
        }
    }
}

fn local_player_tile(client: &Client, base: (i32, i32)) -> Option<(i32, i32, i32)> {
    client.local_player.as_ref().map(|lp| {
        (
            base.0 + lp.route_x[0],
            base.1 + lp.route_z[0],
            client.minusedlevel,
        )
    })
}

fn local_player_view(
    client: &Client,
    base: (i32, i32),
    reuse: Option<&mut LocalPlayerView>,
) -> Option<LocalPlayerView> {
    let lp = client.local_player.as_ref()?;
    let level = client.minusedlevel;
    Some(LocalPlayerView {
        player: PlayerView {
            index: client.self_slot.max(0) as usize,
            network: entity_network_tile(&lp.entity, base, level),
            actor: actor_view(
                ActorViewSource {
                    entity: &lp.entity,
                    base,
                    level,
                    distance: 0,
                    loop_cycle: client.loop_cycle,
                },
                reuse.map(|view| &mut view.player.actor),
                lp.name.as_deref(),
                &client.player_op,
            ),
            combat_level: lp.combat_level,
            skill_level: lp.skill_level,
            headicons: i32::from(lp.headicons),
            weapon: player_weapon(&lp.appearance),
        },
        energy: client.runenergy,
        weight: client.runweight,
        animation_update: client
            .local_animation_update()
            .map(|update| AnimationUpdateView {
                serial: update.serial,
                sequence: update.sequence,
            }),
    })
}

/// Rewrite `out` with the visible remote players, reusing each kept row's
/// text buffers.
fn remote_player_views(client: &Client, base: (i32, i32), out: &mut Vec<PlayerView>) {
    let level = client.minusedlevel;
    let local_tile = local_world_tile(client);
    let mut rows = 0;
    for i in 0..client.player_count as usize {
        let index = client.player_ids[i] as usize;
        if let Some(player) = client.players.get(index).and_then(|p| p.as_ref()) {
            let tile = entity_world_tile(&player.entity, base, level);
            let distance = local_tile
                .map(|(lx, lz)| tile.chebyshev_xz(WorldTile::new(lx, lz, tile.level)))
                .unwrap_or(0);
            let source = ActorViewSource {
                entity: &player.entity,
                base,
                level,
                distance,
                loop_cycle: client.loop_cycle,
            };
            write_row(out, rows, |row| {
                remote_player_view(client, player, index, source, row)
            });
            rows += 1;
        }
    }
    out.truncate(rows);
}

/// One remote player's view; `reuse` is the row it replaces.
fn remote_player_view(
    client: &Client,
    player: &ClientPlayer,
    index: usize,
    source: ActorViewSource<'_>,
    reuse: Option<&mut PlayerView>,
) -> PlayerView {
    PlayerView {
        index,
        network: entity_network_tile(&player.entity, source.base, source.level),
        actor: actor_view(
            source,
            reuse.map(|row| &mut row.actor),
            player.name.as_deref(),
            &client.player_op,
        ),
        combat_level: player.combat_level,
        skill_level: player.skill_level,
        headicons: i32::from(player.headicons),
        weapon: player_weapon(&player.appearance),
    }
}

/// Stat slot `index`; `reuse` is the row it replaces, whose name buffer is kept.
fn stat_view(client: &Client, index: usize, reuse: Option<&mut StatView>) -> StatView {
    let mut name = reuse
        .map(|row| std::mem::take(&mut row.name))
        .unwrap_or_default();
    name.clear();
    name.push_str(Skill::names[index]);
    StatView {
        index: index as i32,
        name,
        effective: client.stat_effective_level[index],
        base: client.stat_base_level[index],
        xp: client.stat_xp[index],
        used: Skill::used[index],
    }
}

fn hitmarks_view(client: &Client) -> Option<HitmarksView> {
    if !client.ingame {
        return None;
    }
    let player = client.local_player.as_ref()?;
    Some(HitmarksView {
        marks: std::array::from_fn(|index| HitmarkView {
            value: player.entity.damage_values[index],
            kind: player.entity.damage_types[index],
            cycle: player.entity.damage_cycles[index],
        }),
        loop_cycle: client.loop_cycle,
    })
}
