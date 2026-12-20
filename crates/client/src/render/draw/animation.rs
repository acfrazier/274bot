use super::projection::get_av_h;
use crate::client::client::Client;
use crate::core::region_cache::MapFlags;
use crate::core::world::LevelHeightmaps;
use crate::core::World;
use crate::dash3d::{ClientNpc, ClientPlayer, ClientProj};
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

/// Advance and visit scene effects without constructing models or a render head.
/// A hosted client already advanced this cycle, so its renderer only visits.
pub(super) fn visit_projectiles(
    client: &mut Client,
    delta: i32,
    mut visit: impl FnMut(&mut World, &crate::dash3d::ClientProj) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    let mut node = client.projectiles.head();
    while let Some(proj) = node {
        if proj.level != client.minusedlevel || client.loop_cycle > proj.t2 {
            client.projectiles.unlink_last();
            node = client.projectiles.next_node();
            continue;
        }
        if client.loop_cycle >= proj.t1 {
            advance_projectile(
                ProjectileContext {
                    groundh: &client.groundh,
                    mapl: &client.mapl,
                    npc: &client.npc,
                    local_player: &client.local_player,
                    players: &client.players,
                    self_slot: client.self_slot,
                    loop_cycle: client.loop_cycle,
                    hosted_animation_cycles: client.hosted_animation_cycles,
                },
                proj,
                delta,
            );
            // A headless client has no `World`; its flight still advances.
            if let Some(world) = client.world.as_deref_mut() {
                visit(world, proj)?;
            }
        }
        node = client.projectiles.next_node();
    }
    Ok(())
}

struct ProjectileContext<'a> {
    groundh: &'a LevelHeightmaps,
    mapl: &'a MapFlags,
    npc: &'a [Option<Box<ClientNpc>>],
    local_player: &'a Option<ClientPlayer>,
    players: &'a [Option<Box<ClientPlayer>>],
    self_slot: i32,
    loop_cycle: i32,
    hosted_animation_cycles: bool,
}

fn advance_projectile(context: ProjectileContext<'_>, proj: &mut ClientProj, delta: i32) {
    if delta == 0 && context.hosted_animation_cycles {
        return;
    }
    if proj.target > 0 {
        let index = (proj.target - 1) as usize;
        if let Some(npc) = context.npc.get(index).and_then(|n| n.as_deref()) {
            let y = get_av_h(context.groundh, context.mapl, npc.x, npc.z, proj.level) - proj.h2;
            proj.set_target(npc.x as f64, y as f64, npc.z as f64, context.loop_cycle);
        }
    }
    if proj.target < 0 {
        let index = -proj.target - 1;
        let player = if index == context.self_slot {
            context.local_player.as_ref()
        } else {
            context
                .players
                .get(index as usize)
                .and_then(|p| p.as_deref())
        };
        if let Some(player) = player {
            let y = get_av_h(
                context.groundh,
                context.mapl,
                player.x,
                player.z,
                proj.level,
            ) - proj.h2;
            proj.set_target(
                player.x as f64,
                y as f64,
                player.z as f64,
                context.loop_cycle,
            );
        }
    }
    proj.move_by(delta);
}

pub(super) fn visit_map_anims(
    client: &mut Client,
    delta: i32,
    mut visit: impl FnMut(&mut World, &crate::dash3d::MapSpotAnim) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    let mut node = client.spotanims.head();
    while let Some(spot) = node {
        if spot.level != client.minusedlevel || spot.anim_complete {
            client.spotanims.unlink_last();
            node = client.spotanims.next_node();
            continue;
        }
        if client.loop_cycle >= spot.start_cycle {
            if delta != 0 || !client.hosted_animation_cycles {
                spot.update(&client.cache, delta);
            }
            if spot.anim_complete {
                client.spotanims.unlink_last();
            } else if let Some(world) = client.world.as_deref_mut() {
                visit(world, spot)?;
            }
        }
        node = client.spotanims.next_node();
    }
    Ok(())
}

impl Client {
    /// Opt into host-owned animation time and advance one completed logic cycle.
    ///
    /// Call after movement on every ordinary and recovered cycle. This updates
    /// map effects, projectile flight, orbit tracking, and open interface models
    /// without drawing, allocating models, reading packets, or writing the wire.
    /// The renderer then only presents those states. Unused, the standalone
    /// client's animation cadence is unchanged.
    /// When `recovered_cycle` is true, this also advances the cutscene camera
    /// after orbit tracking. An ordinary game loop already advances that camera.
    pub fn advance_hosted_animations(&mut self, recovered_cycle: bool) {
        self.hosted_animation_cycles = true;
        if !self.ingame || self.error_loading {
            return;
        }
        if self.scene_state == 2 {
            visit_projectiles(self, 1, |_, _| Ok(())).expect("infallible projectile visitor");
            visit_map_anims(self, 1, |_, _| Ok(())).expect("infallible map animation visitor");
        }
        if self.scene_state == 1 || self.scene_state == 2 {
            Renderer::follow_camera(self);
        }
        if recovered_cycle && self.scene_state == 2 && self.cinema_cam {
            self.cinema_camera();
        }
        for id in [
            self.main_overlay_id,
            self.main_modal_id,
            self.fullscreen_interface_id_0,
            self.fullscreen_interface_id_1,
        ] {
            if id != -1 {
                Renderer::animate_interface(self, id, 1);
            }
        }
        if self.side_modal_id != -1 && Renderer::animate_interface(self, self.side_modal_id, 1) {
            self.redraw_side = true;
        }
        if self.chat_modal_id != -1 && Renderer::animate_interface(self, self.chat_modal_id, 1) {
            self.redraw_chat = true;
        }
    }
}
