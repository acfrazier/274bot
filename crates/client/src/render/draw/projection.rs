use crate::client::client::Client;
use crate::core::world::LevelHeightmaps;
use crate::dash3d::MapFlag;
use crate::graphics::{Colour, Pix3D};

/// `CHAT_COLOURS` from Java (307): the six static bubble colours, keyed by
/// `entity.chat_colour` 0-5 (6-11 are the animated ones).
pub(super) const CHAT_COLOURS: [i32; 6] = [
    Colour::YELLOW,
    Colour::RED,
    Colour::GREEN,
    Colour::CYAN,
    Colour::MAGENTA,
    Colour::WHITE,
];

/// `Client.getAvH` from client-ts (5052): the bilinear ground height at a
/// scene position. A `LinkBelow` flag on the level-1 map lifts the height
/// to the level above, so sprites on a tall loc's upper floor read the
/// upper-floor height instead of the ground's.
pub(crate) fn get_av_h(
    groundh: &LevelHeightmaps,
    mapl: &[Vec<Vec<u8>>],
    scene_x: i32,
    scene_z: i32,
    level: i32,
) -> i32 {
    let tile_x = scene_x >> 7;
    let tile_z = scene_z >> 7;
    if tile_x < 0 || tile_z < 0 || tile_x > 103 || tile_z > 103 {
        return 0;
    }

    // TS 5052: `level < 3 && mapl[1][tileX][tileZ] & LinkBelow != 0`.
    let real_level = if level < 3
        && (mapl[1][tile_x as usize][tile_z as usize] & MapFlag::LINK_BELOW as u8) != 0
    {
        level + 1
    } else {
        level
    };
    let tile_local_x = scene_x & 0x7f;
    let tile_local_z = scene_z & 0x7f;
    let y00 = (groundh[real_level as usize][tile_x as usize][tile_z as usize]
        * (128 - tile_local_x)
        + groundh[real_level as usize][(tile_x + 1) as usize][tile_z as usize] * tile_local_x)
        >> 7;
    let y11 = (groundh[real_level as usize][tile_x as usize][(tile_z + 1) as usize]
        * (128 - tile_local_x)
        + groundh[real_level as usize][(tile_x + 1) as usize][(tile_z + 1) as usize]
            * tile_local_x)
        >> 7;
    (y00 * (128 - tile_local_z) + y11 * tile_local_z) >> 7
}

/// Project one scene point into the fixed 512×334 `area_game` surface.
/// This is the renderer's `getOverlayPos` math without mutable projection
/// scratch; `None` means the point is outside the playable scene or behind
/// the camera.
pub fn project_area_game(client: &Client, x: i32, z: i32, height: i32) -> Option<(i32, i32)> {
    let point = project_overlay_at(client, x, z, height, 256, 167);
    (point != (-1, -1)).then_some(point)
}

/// The eight projected corners of one live NPC's footprint-height box in
/// overlay-canvas pixels. The ground ring comes first, followed by the top
/// ring in the same winding. The client canvas blits `area_game` at (4, 4).
pub fn npc_overlay_box(client: &Client, index: usize) -> Option<[(i32, i32); 8]> {
    if !client.ingame || client.scene_state != 2 {
        return None;
    }
    let npc = client.npc.get(index)?.as_deref()?;
    if !npc.is_ready() || npc.size <= 0 || npc.height <= 0 {
        return None;
    }
    let half = npc.size.checked_mul(64)?;
    let corners = [(-half, -half), (half, -half), (half, half), (-half, half)];
    let mut out = [(0, 0); 8];
    for (ring, height) in [0, npc.height].into_iter().enumerate() {
        for (corner, (dx, dz)) in corners.into_iter().enumerate() {
            let (x, y) = project_area_game(
                client,
                npc.x.checked_add(dx)?,
                npc.z.checked_add(dz)?,
                height,
            )?;
            out[ring * 4 + corner] = (x.checked_add(4)?, y.checked_add(4)?);
        }
    }
    Some(out)
}

pub(super) fn project_overlay_at(
    client: &Client,
    x: i32,
    z: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
) -> (i32, i32) {
    if x < 128 || z < 128 || x > 13056 || z > 13056 {
        return (-1, -1);
    }
    let y = get_av_h(&client.groundh, &client.mapl, x, z, client.minusedlevel) - height;
    let dx = x - client.cam_x;
    let dy = y - client.cam_y;
    let dz = z - client.cam_z;
    let sin_pitch = Pix3D::sin_table()[(client.cam_pitch & 0x7ff) as usize];
    let cos_pitch = Pix3D::cos_table()[(client.cam_pitch & 0x7ff) as usize];
    let sin_yaw = Pix3D::sin_table()[(client.cam_yaw & 0x7ff) as usize];
    let cos_yaw = Pix3D::cos_table()[(client.cam_yaw & 0x7ff) as usize];
    let projected_x = dz
        .wrapping_mul(sin_yaw)
        .wrapping_add(dx.wrapping_mul(cos_yaw))
        >> 16;
    let depth_yaw = dz
        .wrapping_mul(cos_yaw)
        .wrapping_sub(dx.wrapping_mul(sin_yaw))
        >> 16;
    let projected_y = dy
        .wrapping_mul(cos_pitch)
        .wrapping_sub(depth_yaw.wrapping_mul(sin_pitch))
        >> 16;
    let depth = dy
        .wrapping_mul(sin_pitch)
        .wrapping_add(depth_yaw.wrapping_mul(cos_pitch))
        >> 16;
    if depth >= 50 {
        (
            origin_x + (projected_x << 9) / depth,
            origin_y + (projected_y << 9) / depth,
        )
    } else {
        (-1, -1)
    }
}
