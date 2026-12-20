use super::detail::{draw_detail, MinimapDetail};
use crate::client::client::Client;
use crate::core::build::random_float;
use crate::dash3d::{BuildArea, CollisionFlag, MapFlag};
use crate::graphics::{Pix2D, Pix32};
use crate::io::ClientProt;
use crate::render::Renderer;

impl Renderer {
    /// `minimapBuildBuffer(level)` from client-ts (5280-5387): compose the
    /// 512×512 minimap buffer from `mapl` (the ground pass through
    /// `render_2d_ground`, then the loc wall/scene lines and icons through
    /// `draw_detail`), scan the ground decors for the active map-function
    /// dots, and send the anticheat cycle counter.
    pub fn minimap_build_buffer(&mut self, client: &mut Client, level: i32) {
        client.ensure_render_world();
        let Some(mm) = self.minimap.as_mut() else {
            return;
        };
        for pixel in mm.data.iter_mut() {
            *pixel = 0;
        }
        render_minimap_ground(&self.world, client, level, &mut mm.data);
        let media = self.media.clone();
        let (mapscene, mapfunction) = {
            let mapscene = media
                .sprites_377
                .as_ref()
                .map_or(media.mapscene.as_slice(), |sprites| {
                    sprites.mapscene.as_slice()
                });
            let mapfunction = media
                .sprites_377
                .as_ref()
                .map_or(media.mapfunction.as_slice(), |sprites| {
                    sprites.mapfunction.as_slice()
                });
            (mapscene, mapfunction)
        };
        render_minimap_details(client, level, mapscene, &mut mm.data);
        self.collect_map_functions(client, mapfunction);
        if !client.revision().spec().uses_legacy_wire {
            client.minimap_buffer_packet_377();
            return;
        }
        self.cyclelogic3 += 1;
        if self.cyclelogic3 > 112 {
            self.cyclelogic3 = 0;
            client
                .out
                .p1_enc(client.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC3));
            client.out.p1(50);
        }
    }

    fn collect_map_functions(&mut self, client: &Client, mapfunction: &[Option<Pix32>]) {
        self.active_map_function_count = 0;
        for x in 0..BuildArea::SIZE {
            for z in 0..BuildArea::SIZE {
                self.collect_map_function(client, mapfunction, x, z);
            }
        }
    }

    fn collect_map_function(
        &mut self,
        client: &Client,
        mapfunction: &[Option<Pix32>],
        x: i32,
        z: i32,
    ) {
        let typecode = client
            .world
            .as_deref()
            .expect(crate::render::RENDER_WORLD)
            .gd_type(client.minusedlevel, x, z);
        if typecode == 0 {
            return;
        }
        let loc_id = (typecode >> 14) & 0x7fff;
        let func = client.cache.loc(loc_id as usize).mapfunction;
        if func < 0 {
            return;
        }
        let (stx, stz) = map_function_position(client, func, x, z);
        let count = self.active_map_function_count as usize;
        if count < self.active_map_functions.len() {
            self.active_map_functions[count] = mapfunction
                .get(func as usize)
                .and_then(|sprite| sprite.clone());
            self.active_map_function_x[count] = stx;
            self.active_map_function_z[count] = stz;
            self.active_map_function_count += 1;
        }
    }
}

fn render_minimap_ground(
    renderer: &crate::render::world::RenderWorld,
    client: &Client,
    level: i32,
    pixels: &mut [i32],
) {
    let world = client.world.as_deref().expect(crate::render::RENDER_WORLD);
    for z in 1..BuildArea::SIZE - 1 {
        let mut offset = (BuildArea::SIZE - 1 - z) * 512 * 4 + 24628;
        for x in 1..BuildArea::SIZE - 1 {
            if ground_visible(client, level, x, z) {
                renderer.render_2d_ground(world, level, x, z, pixels, offset);
            }
            if upper_ground_visible(client, level, x, z) {
                renderer.render_2d_ground(world, level + 1, x, z, pixels, offset);
            }
            offset += 4;
        }
    }
}

fn render_minimap_details(
    client: &Client,
    level: i32,
    mapscene: &[Option<crate::graphics::Pix8>],
    pixels: &mut [i32],
) {
    let detail = MinimapDetail {
        world: client.world.as_deref().expect(crate::render::RENDER_WORLD),
        cache: &client.cache,
        mapscene,
        inactive_rgb: random_inactive_rgb(),
        active_rgb: random_active_rgb(),
    };
    let mut surface = Pix2D::with_pixels(pixels, 512, 512);
    for z in 1..BuildArea::SIZE - 1 {
        for x in 1..BuildArea::SIZE - 1 {
            if ground_visible(client, level, x, z) {
                draw_detail(detail, &mut surface, level, x, z);
            }
            if upper_ground_visible(client, level, x, z) {
                draw_detail(detail, &mut surface, level + 1, x, z);
            }
        }
    }
}

fn ground_visible(client: &Client, level: i32, x: i32, z: i32) -> bool {
    client.mapl[level as usize][x as usize][z as usize] as i32
        & (MapFlag::VIS_BELOW | MapFlag::FORCE_HIGH_DETAIL)
        == 0
}

fn upper_ground_visible(client: &Client, level: i32, x: i32, z: i32) -> bool {
    level < 3
        && client.mapl[level as usize + 1][x as usize][z as usize] as i32 & MapFlag::VIS_BELOW != 0
}

fn random_inactive_rgb() -> i32 {
    ((((random_float() * 20.0) as i32) + 228) << 16)
        + ((((random_float() * 20.0) as i32) + 228) << 8)
        + (random_float() * 20.0) as i32
        + 228
}

fn random_active_rgb() -> i32 {
    (((random_float() * 20.0) as i32) + 228) << 16
}

fn map_function_position(client: &Client, func: i32, x: i32, z: i32) -> (i32, i32) {
    let mut stx = x;
    let mut stz = z;
    if matches!(func, 22 | 29 | 34 | 36 | 46 | 47 | 48) {
        return (stx, stz);
    }
    let flags = &client.collision[client.minusedlevel as usize].flags;
    for _ in 0..10 {
        let random = (random_float() * 4.0) as i32;
        if random == 0
            && stx > 0
            && stx > x - 3
            && flags[(stx - 1) as usize][stz as usize] & CollisionFlag::PL_WALK_E
                == CollisionFlag::_OPEN
        {
            stx -= 1;
        }
        if random == 1
            && stx < BuildArea::SIZE - 1
            && stx < x + 3
            && flags[(stx + 1) as usize][stz as usize] & CollisionFlag::PL_WALK_W
                == CollisionFlag::_OPEN
        {
            stx += 1;
        }
        if random == 2
            && stz > 0
            && stz > z - 3
            && flags[stx as usize][(stz - 1) as usize] & CollisionFlag::PL_WALK_N
                == CollisionFlag::_OPEN
        {
            stz -= 1;
        }
        if random == 3
            && stz < BuildArea::SIZE - 1
            && stz < z + 3
            && flags[stx as usize][(stz + 1) as usize] & CollisionFlag::PL_WALK_S
                == CollisionFlag::_OPEN
        {
            stz += 1;
        }
    }
    (stx, stz)
}
