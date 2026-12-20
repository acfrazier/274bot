use super::super::animation::{visit_map_anims, visit_projectiles};
use super::super::projection::get_av_h;
use crate::client::client::Client;
use crate::core::build::random_float;
use crate::dash3d::{BuildArea, ClientNpc, ClientPlayer, SceneModel, TileSpan};
use crate::io::ClientProt;
use crate::render::budget::{RenderBudget, RenderLimit};
use crate::render::Renderer;

struct PlayerPlacement {
    id: i32,
    x: i32,
    y: i32,
    z: i32,
    yaw: i32,
    padding: bool,
    has_loc_model: bool,
    stx: i32,
    stz: i32,
    min_tile_x: i32,
    max_tile_x: i32,
    min_tile_z: i32,
    max_tile_z: i32,
}

impl Renderer {
    /// `addPlayers` from client-ts (4260): add the local player (or every
    /// player) as a dynamic sprite at its ground height. Java
    /// `Client.addPlayers` (7576-7584) / TS 4265-4275: arriving on the dest
    /// tile clears `minimapFlagX` (the draw gate) and ticks
    /// `ANTICHEAT_CYCLELOGIC6`. The tile-occupancy stamp is kept so a
    /// second entity on a tile defers to the first this cycle.
    pub(crate) fn add_players(
        &mut self,
        client: &mut Client,
        add_self: bool,
    ) -> Result<(), RenderLimit> {
        if client.local_player.is_none() {
            return Ok(());
        }
        clear_arrival_flag(client);
        let count = if add_self { 1 } else { client.player_count };
        for i in 0..count as usize {
            self.add_player(client, i, add_self)?;
        }
        Ok(())
    }

    fn add_player(
        &mut self,
        client: &mut Client,
        index: usize,
        add_self: bool,
    ) -> Result<(), RenderLimit> {
        let (player, id) = if add_self {
            let Some(player) = client.local_player.as_mut() else {
                return Ok(());
            };
            (player, crate::client::client::LOCAL_PLAYER_INDEX << 14)
        } else {
            let player_id = client.player_ids[index];
            let Some(player) = client
                .players
                .get_mut(player_id as usize)
                .and_then(|p| p.as_deref_mut())
            else {
                return Ok(());
            };
            (player, player_id << 14)
        };
        if !player.is_ready() {
            return Ok(());
        }
        player.low_memory = false;
        if ((client.config.lowmem && client.player_count > 50) || client.player_count > 200)
            && !add_self
            && player.secondary_anim == player.readyanim
        {
            player.low_memory = true;
        }
        let stx = player.x >> 7;
        let stz = player.z >> 7;
        if !(0..BuildArea::SIZE).contains(&stx) || !(0..BuildArea::SIZE).contains(&stz) {
            return Ok(());
        }
        let y = get_av_h(
            &client.groundh,
            &client.mapl,
            player.x,
            player.z,
            client.minusedlevel,
        );
        if player.loc_model.is_some() && client.loop_cycle >= player.loc_stop_cycle {
            player.loc_model = None;
        }
        let has_loc_model = player.loc_model.is_some()
            && client.loop_cycle >= player.loc_start_cycle
            && client.loop_cycle < player.loc_stop_cycle;
        if has_loc_model {
            player.low_memory = false;
        }
        player.y = y;
        let model = prepare_player_model(player, &client.cache, client.loop_cycle, &client.var)?;
        let placement = PlayerPlacement {
            id,
            x: player.x,
            y: player.y,
            z: player.z,
            yaw: player.yaw,
            padding: player.needs_forward_draw_padding,
            has_loc_model,
            stx,
            stz,
            min_tile_x: player.min_tile_x,
            max_tile_x: player.max_tile_x,
            min_tile_z: player.min_tile_z,
            max_tile_z: player.max_tile_z,
        };
        self.insert_player(client, placement, model)
    }

    fn insert_player(
        &mut self,
        client: &mut Client,
        placement: PlayerPlacement,
        model: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        self.world.prepare_dynamic_storage(
            client
                .world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD),
        )?;
        if !placement.has_loc_model {
            if (placement.x & 0x7f) == 64 && (placement.z & 0x7f) == 64 {
                let tile = (placement.stx * BuildArea::SIZE + placement.stz) as usize;
                if self.tile_last_occupied_cycle[tile] == self.scene_cycle {
                    return Ok(());
                }
                self.tile_last_occupied_cycle[tile] = self.scene_cycle;
            }
            if let Some(index) = client
                .world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD)
                .add_dynamic(
                    client.minusedlevel,
                    [placement.x, placement.y, placement.z],
                    placement.id,
                    placement.yaw,
                    60,
                    placement.padding,
                )
            {
                self.world.set_sprite_model(
                    client.world.as_deref().expect(crate::render::RENDER_WORLD),
                    index,
                    model,
                )?;
            }
        } else if let Some(index) = client
            .world
            .as_deref_mut()
            .expect(crate::render::RENDER_WORLD)
            .add_dynamic2(
                client.minusedlevel,
                [placement.x, placement.y, placement.z],
                TileSpan {
                    min_x: placement.min_tile_x,
                    max_x: placement.max_tile_x,
                    min_z: placement.min_tile_z,
                    max_z: placement.max_tile_z,
                },
                placement.id,
                placement.yaw,
            )
        {
            self.world.set_sprite_model(
                client.world.as_deref().expect(crate::render::RENDER_WORLD),
                index,
                model,
            )?;
        }
        Ok(())
    }

    /// `addNpcs` from client-ts (4328): add every NPC as a dynamic sprite,
    /// split by the `alwaysontop` flag.
    pub(crate) fn add_npcs(
        &mut self,
        client: &mut Client,
        alwaysontop: bool,
    ) -> Result<(), RenderLimit> {
        for i in 0..client.npc_count as usize {
            let npc_id = client.npc_ids[i];
            let typecode = (npc_id << 14) + 0x2000_0000;
            let Some(npc) = client
                .npc
                .get_mut(npc_id as usize)
                .and_then(|n| n.as_deref_mut())
            else {
                continue;
            };
            let Some(npc_type_id) = npc.r#type else {
                continue;
            };
            if client.cache.npc(npc_type_id).alwaysontop != alwaysontop {
                continue;
            }
            if self.npc_tile_blocked(npc) {
                continue;
            }
            let y = get_av_h(
                &client.groundh,
                &client.mapl,
                npc.x,
                npc.z,
                client.minusedlevel,
            );
            let model = prepare_npc_model(npc, &client.cache, client.loop_cycle, &client.var)?;
            self.world.prepare_dynamic_storage(
                client
                    .world
                    .as_deref_mut()
                    .expect(crate::render::RENDER_WORLD),
            )?;
            if let Some(index) = client
                .world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD)
                .add_dynamic(
                    client.minusedlevel,
                    [npc.x, y, npc.z],
                    typecode,
                    npc.yaw,
                    (npc.size - 1) * 64 + 60,
                    npc.needs_forward_draw_padding,
                )
            {
                self.world.set_sprite_model(
                    client.world.as_deref().expect(crate::render::RENDER_WORLD),
                    index,
                    model,
                )?;
            }
        }
        Ok(())
    }

    fn npc_tile_blocked(&mut self, npc: &ClientNpc) -> bool {
        let stx = npc.x >> 7;
        let stz = npc.z >> 7;
        if !(0..BuildArea::SIZE).contains(&stx) || !(0..BuildArea::SIZE).contains(&stz) {
            return true;
        }
        if npc.size == 1 && (npc.x & 0x7f) == 64 && (npc.z & 0x7f) == 64 {
            let tile = (stx * BuildArea::SIZE + stz) as usize;
            if self.tile_last_occupied_cycle[tile] == self.scene_cycle {
                return true;
            }
            self.tile_last_occupied_cycle[tile] = self.scene_cycle;
        }
        false
    }

    /// `addProjectiles` from client-ts (4356): unlink projectiles whose
    /// level no longer matches or whose flight window passed, retarget the
    /// rest onto their npc/player target, advance them by
    /// `world_update_num`, and re-add them as dynamic sprites. The
    /// `cyclelogic1` anticheat payload (TS 4387-4413) writes a length-
    /// prefixed random blob.
    pub(crate) fn add_projectiles(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        let delta = if client.hosted_animation_cycles {
            0
        } else {
            client.world_update_num
        };
        visit_projectiles(client, delta, |world, proj| -> Result<(), RenderLimit> {
            let (x, y, z, yaw) = (proj.x as i32, proj.y as i32, proj.z as i32, proj.yaw);
            let model = Some(SceneModel::Proj(proj.clone()));
            self.world.prepare_dynamic_storage(world)?;
            if let Some(index) = world.add_dynamic(proj.level, [x, y, z], -1, yaw, 60, false) {
                self.world.set_sprite_model(world, index, model)?;
            }
            Ok(())
        })?;
        if client.revision().is_377() {
            client.projectiles_packet_377();
            return Ok(());
        }
        self.cyclelogic1 += 1;
        if self.cyclelogic1 > 1174 {
            self.cyclelogic1 = 0;
            write_projectile_anticheat(client);
        }
        Ok(())
    }

    /// `addMapAnim` from client-ts (4416): unlink spots on the wrong level
    /// or already complete; otherwise advance (`update` with
    /// `world_update_num`), unlink when that completes the anim, else place
    /// the spot as a dynamic sprite (typecode -1, yaw 0, padding 60).
    pub(crate) fn add_map_anim(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        let delta = if client.hosted_animation_cycles {
            0
        } else {
            client.world_update_num
        };
        visit_map_anims(client, delta, |world, spot| -> Result<(), RenderLimit> {
            let model = Some(SceneModel::SpotAnim(spot.clone()));
            self.world.prepare_dynamic_storage(world)?;
            if let Some(index) =
                world.add_dynamic(spot.level, [spot.x, spot.y, spot.z], -1, 0, 60, false)
            {
                self.world.set_sprite_model(world, index, model)?;
            }
            Ok(())
        })?;
        Ok(())
    }
}

fn clear_arrival_flag(client: &mut Client) {
    if let Some(player) = client.local_player.as_ref() {
        if player.x >> 7 == client.minimap_flag_x && player.z >> 7 == client.minimap_flag_z {
            client.minimap_flag_x = 0;
            if !client.revision().is_377() {
                client.cyclelogic6 += 1;
                if client.cyclelogic6 > 122 {
                    client.cyclelogic6 = 0;
                    client
                        .out
                        .p1_enc(client.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC6));
                    client.out.p1(62);
                }
            }
        }
    }
}

fn prepare_player_model(
    player: &mut ClientPlayer,
    cache: &crate::config::Cache,
    loop_cycle: i32,
    vars: &[i32],
) -> Result<Option<SceneModel>, RenderLimit> {
    if RenderBudget::is_scoped() {
        let mut scene_model = SceneModel::Player(player.clone());
        let temporary = scene_model.try_get_temp_model_for_render(cache, loop_cycle, vars)?;
        if let SceneModel::Player(prepared_player) = &scene_model {
            player.height = prepared_player.height;
        }
        drop(temporary);
        Ok(Some(scene_model))
    } else {
        Ok(player
            .get_temp_model(cache, loop_cycle)
            .map(|m| SceneModel::Model(m.into())))
    }
}

fn prepare_npc_model(
    npc: &mut ClientNpc,
    cache: &crate::config::Cache,
    loop_cycle: i32,
    vars: &[i32],
) -> Result<Option<SceneModel>, RenderLimit> {
    if RenderBudget::is_scoped() {
        let mut scene_model = SceneModel::Npc(npc.clone());
        let temporary = scene_model.try_get_temp_model_for_render(cache, loop_cycle, vars)?;
        if let SceneModel::Npc(prepared_npc) = &scene_model {
            npc.height = prepared_npc.height;
        }
        drop(temporary);
        Ok(Some(scene_model))
    } else {
        Ok(npc
            .get_temp_model(cache, loop_cycle)
            .map(|m| SceneModel::Model(m.into())))
    }
}

fn write_projectile_anticheat(client: &mut Client) {
    client
        .out
        .p1_enc(client.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC1));
    client.out.p1(0);
    let start = client.out.pos;
    write_projectile_packet_body(client);
    client.out.psize1((client.out.pos - start) as i32);
}

fn write_projectile_packet_body(client: &mut Client) {
    if projectile_random_bit() {
        client.out.p2(11499);
    }
    client.out.p2(10548);
    if projectile_random_bit() {
        client.out.p1(139);
    }
    if projectile_random_bit() {
        client.out.p1(94);
    }
    client.out.p2(51693);
    client.out.p1(16);
    client.out.p2(15036);
    if projectile_random_bit() {
        client.out.p1(65);
    }
    client.out.p1(projectile_random_byte());
    client.out.p2(22990);
}

fn projectile_random_bit() -> bool {
    (random_float() * 2.0) as i32 == 0
}

fn projectile_random_byte() -> i32 {
    (random_float() * 256.0) as i32
}
