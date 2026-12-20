use super::projection::{get_av_h, project_overlay_at};
use crate::client::client::Client;
use crate::dash3d::{BuildArea, MapFlag};
use crate::graphics::Pix3D;
use crate::render::Renderer;

#[derive(Debug, Clone, Copy)]
pub(crate) struct CamFollowArgs {
    pub(crate) pitch: i32,
    pub(crate) yaw: i32,
    pub(crate) target_x: i32,
    pub(crate) target_y: i32,
    pub(crate) target_z: i32,
    pub(crate) distance: i32,
}

impl Renderer {
    /// `camFollow` from client-ts (4432): position the eye at `distance`
    /// along the inverse pitch/yaw from the target. Writes only the
    /// client's camera; no renderer state is involved.
    pub(crate) fn cam_follow(client: &mut Client, args: CamFollowArgs) {
        let inv_pitch = (2048 - args.pitch) & 0x7ff;
        let inv_yaw = (2048 - args.yaw) & 0x7ff;

        let mut x = 0i32;
        let mut y = 0i32;
        let mut z = args.distance;

        if inv_pitch != 0 {
            let sin = Pix3D::sin_table()[inv_pitch as usize];
            let cos = Pix3D::cos_table()[inv_pitch as usize];
            let tmp = (y * cos - args.distance * sin) >> 16;
            z = (y * sin + args.distance * cos) >> 16;
            y = tmp;
        }

        if inv_yaw != 0 {
            let sin = Pix3D::sin_table()[inv_yaw as usize];
            let cos = Pix3D::cos_table()[inv_yaw as usize];
            let tmp = (z * sin + x * cos) >> 16;
            z = (z * cos - x * sin) >> 16;
            x = tmp;
        }

        client.cam_x = args.target_x - x;
        client.cam_y = args.target_y - y;
        client.cam_z = args.target_z - z;
        client.cam_pitch = args.pitch;
        client.cam_yaw = args.yaw;
    }
}

impl Renderer {
    /// `camShake` jitter from client-ts (4211-4235): for each active axis,
    /// add `random * (ran*2 + 1) - ran + sin(cycle * amp/100) * shakeRan`
    /// to the rendered eye — x/y/z positions, the 11-bit yaw, or the pitch
    /// clamped to 128..383. TS mutates `cam*` in place for `renderAll` and
    /// restores the pre-jitter snapshot afterwards; the caller passes that
    /// snapshot in and receives the jittered eye to render with.
    pub fn cam_shake_jitter(
        &mut self,
        client: &mut Client,
        cam_x: i32,
        cam_y: i32,
        cam_z: i32,
        cam_pitch: i32,
        cam_yaw: i32,
    ) -> (i32, i32, i32, i32, i32) {
        let mut cam_x = cam_x;
        let mut cam_y = cam_y;
        let mut cam_z = cam_z;
        let mut cam_pitch = cam_pitch;
        let mut cam_yaw = cam_yaw;

        for axis in 0..5 {
            if !client.cam_shake[axis] {
                continue;
            }

            let jitter = (self.rand.next_double() * (client.cam_shake_axis[axis] * 2 + 1) as f64
                - client.cam_shake_axis[axis] as f64
                + (client.cam_shake_cycle[axis] as f64
                    * (client.cam_shake_amp[axis] as f64 / 100.0))
                    .sin()
                    * client.cam_shake_ran[axis] as f64) as i32;

            match axis {
                0 => cam_x += jitter,
                1 => cam_y += jitter,
                2 => cam_z += jitter,
                3 => cam_yaw = (cam_yaw + jitter) & 0x7ff,
                _ => {
                    cam_pitch += jitter;
                    cam_pitch = cam_pitch.clamp(128, 383);
                }
            }
        }

        (cam_x, cam_y, cam_z, cam_pitch, cam_yaw)
    }
}

impl Renderer {
    /// `followCamera` from client-ts (3222), run from `mainredraw` while
    /// `scene_state` is 1 or 2: the orbit camera chases the local player
    /// (snapped when more than 500 away, then a `/16` ease), the arrow keys
    /// (`key_held[1..4]`) steer yaw/pitch through the TS velocity fields,
    /// and `camera_pitch_clamp` eases toward the surrounding-terrain clamp.
    /// Java `followCamera` (10125-10127) lifts each 9×9 neighbor with
    /// `mapl[1] & LinkBelow` before subtracting `groundh`; without that,
    /// a bridge over a drop reads the undercroft and the pitch slams
    /// top-down. `macro_camera_x/z` stay 0 (TS initial values; the macro
    /// random-drift block is a separate gameLoop chunk not ported).
    pub fn follow_camera(client: &mut Client) {
        let Some(player) = &client.local_player else {
            return;
        };
        let orbit = (
            player.x + client.macro_camera_x,
            player.z + client.macro_camera_z,
        );
        Self::update_orbit_target(client, orbit);
        Self::update_orbit_velocity(client);
        Self::update_orbit_angles(client);
        Self::update_camera_pitch_clamp(client);
    }

    fn update_orbit_target(client: &mut Client, orbit: (i32, i32)) {
        let (orbit_x, orbit_z) = orbit;
        if (client.orbit_camera_x - orbit_x).abs() > 500
            || (client.orbit_camera_z - orbit_z).abs() > 500
        {
            client.orbit_camera_x = orbit_x;
            client.orbit_camera_z = orbit_z;
        }
        if client.orbit_camera_x != orbit_x {
            client.orbit_camera_x += (orbit_x - client.orbit_camera_x) / 16;
        }
        if client.orbit_camera_z != orbit_z {
            client.orbit_camera_z += (orbit_z - client.orbit_camera_z) / 16;
        }
    }

    fn update_orbit_velocity(client: &mut Client) {
        if client.shell.key_held[1] == 1 {
            client.orbit_camera_yaw_velocity += (-client.orbit_camera_yaw_velocity - 24) / 2;
        } else if client.shell.key_held[2] == 1 {
            client.orbit_camera_yaw_velocity += (24 - client.orbit_camera_yaw_velocity) / 2;
        } else {
            client.orbit_camera_yaw_velocity /= 2;
        }
        if client.shell.key_held[3] == 1 {
            client.orbit_camera_pitch_velocity += (12 - client.orbit_camera_pitch_velocity) / 2;
        } else if client.shell.key_held[4] == 1 {
            client.orbit_camera_pitch_velocity += (-client.orbit_camera_pitch_velocity - 12) / 2;
        } else {
            client.orbit_camera_pitch_velocity /= 2;
        }
    }

    fn update_orbit_angles(client: &mut Client) {
        client.orbit_camera_yaw =
            (client.orbit_camera_yaw + client.orbit_camera_yaw_velocity / 2) & 0x7ff;
        client.orbit_camera_pitch =
            (client.orbit_camera_pitch + client.orbit_camera_pitch_velocity / 2).clamp(128, 383);
    }

    fn update_camera_pitch_clamp(client: &mut Client) {
        let orbit_tile_x = client.orbit_camera_x >> 7;
        let orbit_tile_z = client.orbit_camera_z >> 7;
        let orbit_y = get_av_h(
            &client.groundh,
            &client.mapl,
            client.orbit_camera_x,
            client.orbit_camera_z,
            client.minusedlevel,
        );
        let mut max_y = 0;
        if orbit_tile_x > 3 && orbit_tile_z > 3 && orbit_tile_x < 100 && orbit_tile_z < 100 {
            for x in (orbit_tile_x - 4)..=(orbit_tile_x + 4) {
                for z in (orbit_tile_z - 4)..=(orbit_tile_z + 4) {
                    // Java 10125: `if (level < 3 && (mapl[1][x][z] & 0x2) == 2) level++`.
                    let mut level = client.minusedlevel;
                    if level < 3
                        && (client.mapl[1][x as usize][z as usize] & MapFlag::LINK_BELOW as u8) != 0
                    {
                        level += 1;
                    }
                    let y = orbit_y - client.groundh[level as usize][x as usize][z as usize];
                    if y > max_y {
                        max_y = y;
                    }
                }
            }
        }
        let clamp = (max_y * 192).clamp(32768, 98048);
        if clamp > client.camera_pitch_clamp {
            client.camera_pitch_clamp += (clamp - client.camera_pitch_clamp) / 24;
        } else if clamp < client.camera_pitch_clamp {
            client.camera_pitch_clamp += (clamp - client.camera_pitch_clamp) / 80;
        }
    }
}

impl Renderer {
    /// `roofCheck` from Java (9248-9327) / client-ts (4476): the highest
    /// level drawn this frame. A `RemoveRoof` (0x4) flag on the camera
    /// tile, on any tile along the Bresenham-style ray from the camera to
    /// the local player, or on the player's own tile drops the roof to
    /// `minusedlevel`.
    pub fn roof_check(&self, client: &Client) -> i32 {
        let mut top = 3;
        let Some(player) = &client.local_player else {
            return top;
        };
        if client.cam_pitch < 310 {
            let camera = (client.cam_x >> 7, client.cam_z >> 7);
            let target = (player.x >> 7, player.z >> 7);
            if self.roof_ray(client, camera, target) {
                top = client.minusedlevel;
            }
        }
        if self.mapl_remove_roof(client, client.minusedlevel, player.x >> 7, player.z >> 7) {
            top = client.minusedlevel;
        }
        top
    }

    fn roof_ray(&self, client: &Client, camera: (i32, i32), target: (i32, i32)) -> bool {
        if self.mapl_remove_roof(client, client.minusedlevel, camera.0, camera.1) {
            return true;
        }
        let dx = (target.0 - camera.0).abs();
        let dz = (target.1 - camera.1).abs();
        if dx > dz {
            self.roof_ray_x(client, camera, target)
        } else {
            self.roof_ray_z(client, camera, target)
        }
    }

    fn roof_ray_x(&self, client: &Client, mut tile: (i32, i32), target: (i32, i32)) -> bool {
        if tile.0 == target.0 {
            return false;
        }
        let delta = (target.1 - tile.1).abs() * 65536 / (target.0 - tile.0).abs();
        let mut accumulator = 32768;
        while tile.0 != target.0 {
            tile.0 = step_toward(tile.0, target.0);
            if self.mapl_remove_roof(client, client.minusedlevel, tile.0, tile.1) {
                return true;
            }
            accumulator += delta;
            if accumulator >= 65536 {
                accumulator -= 65536;
                tile.1 = step_toward(tile.1, target.1);
                if self.mapl_remove_roof(client, client.minusedlevel, tile.0, tile.1) {
                    return true;
                }
            }
        }
        false
    }

    fn roof_ray_z(&self, client: &Client, mut tile: (i32, i32), target: (i32, i32)) -> bool {
        if tile.1 == target.1 {
            return false;
        }
        let delta = (target.0 - tile.0).abs() * 65536 / (target.1 - tile.1).abs();
        let mut accumulator = 32768;
        while tile.1 != target.1 {
            tile.1 = step_toward(tile.1, target.1);
            if self.mapl_remove_roof(client, client.minusedlevel, tile.0, tile.1) {
                return true;
            }
            accumulator += delta;
            if accumulator >= 65536 {
                accumulator -= 65536;
                tile.0 = step_toward(tile.0, target.0);
                if self.mapl_remove_roof(client, client.minusedlevel, tile.0, tile.1) {
                    return true;
                }
            }
        }
        false
    }
}

fn step_toward(current: i32, target: i32) -> i32 {
    if current < target {
        current + 1
    } else if current > target {
        current - 1
    } else {
        current
    }
}

impl Renderer {}

impl Renderer {
    /// `roofCheck2` from Java (9329-9331) / client-ts (4467): the
    /// cutscene-camera roof level. `minusedlevel` only while the eye is
    /// under the roof (within 800 of the ground) on a `RemoveRoof` tile; a
    /// high camera or a clean tile draws every level.
    pub fn roof_check2(&self, client: &Client) -> i32 {
        let y = get_av_h(
            &client.groundh,
            &client.mapl,
            client.cam_x,
            client.cam_z,
            client.minusedlevel,
        );
        if y - client.cam_y >= 800
            || !self.mapl_remove_roof(
                client,
                client.minusedlevel,
                client.cam_x >> 7,
                client.cam_z >> 7,
            )
        {
            3
        } else {
            client.minusedlevel
        }
    }
}

impl Renderer {
    /// `mapl[level][x][z] & MapFlag::REMOVE_ROOF` with the Java array
    /// bounds (`BuildArea::SIZE` per side); out-of-range reads are "no
    /// flag".
    fn mapl_remove_roof(&self, client: &Client, level: i32, x: i32, z: i32) -> bool {
        if !(0..BuildArea::LEVELS).contains(&level)
            || !(0..BuildArea::SIZE).contains(&x)
            || !(0..BuildArea::SIZE).contains(&z)
        {
            return false;
        }
        (client.mapl[level as usize][x as usize][z as usize] & MapFlag::REMOVE_ROOF as u8) != 0
    }
}

impl Renderer {
    /// `getOverlayPos` from Java (2031-2056): project a scene point onto the
    /// screen origin. The 11-bit pitch/yaw rotate keeps Java's i32 wrap on
    /// the `>> 16` products; `project_x`/`project_y` are -1 when the point
    /// is off the playable scene or behind the camera (`z' < 50`).
    pub fn get_overlay_pos(&mut self, client: &mut Client, x: i32, z: i32, height: i32) {
        client.ensure_render_world();
        let (px, py) = self.project_overlay(client, x, z, height);
        self.project_x = px;
        self.project_y = py;
    }
}

impl Renderer {
    /// The `getOverlayPos` math (Java 2031-2056) as a pure read, so
    /// `entity_overlays` can project while holding entity borrows. The
    /// nav-debug paint reuses it for the tile/hull projections.
    pub(crate) fn project_overlay(
        &self,
        client: &Client,
        x: i32,
        z: i32,
        height: i32,
    ) -> (i32, i32) {
        project_overlay_at(
            client,
            x,
            z,
            height,
            self.pix3d.origin_x,
            self.pix3d.origin_y,
        )
    }
}
