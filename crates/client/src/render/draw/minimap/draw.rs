use super::dots::{minimap_draw_arrow, minimap_draw_dot, MapRotation};
use crate::client::client::Client;
use crate::dash3d::{BuildArea, ClientPlayer};
use crate::graphics::{Colour, Pix2D, Pix32};
use crate::render::Renderer;
use crate::util::JString;

impl Renderer {
    /// `minimapDraw` from client-ts (11279): rotate-plot the composed
    /// minimap buffer (146×151 window) and the compass (33×33) into
    /// `area_map` through the `mapback` scanline masks, then the map
    /// functions, ground-object/npc/player dots, hint arrows, the flag
    /// marker, and the white local-player square. `minimap_state == 2`
    /// blackens the masked-out region and draws only the compass (TS
    /// 11286-11299). Friend and team precedence follows each revision.
    /// The `areaGame.setPixels()` target switches are no-ops (the `Pix2D`
    /// surface is bound here).
    pub(crate) fn minimap_draw(&mut self, client: &mut Client) {
        let Some(player) = client.local_player.as_ref() else {
            return;
        };
        let player_x = player.x;
        let player_z = player.z;
        let local_team = player.team;
        let Some(mut map) = self.area_map.take() else {
            return;
        };
        let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
        self.draw_minimap_state(client, player_x, player_z, local_team, &mut surface);
        self.area_map = Some(map);
    }

    fn draw_minimap_state(
        &mut self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        local_team: u8,
        surface: &mut Pix2D,
    ) {
        if client.minimap_state == 2 {
            self.draw_minimap_loading_state(client, surface);
            return;
        }
        self.draw_minimap_frame(client, player_x, player_z, local_team, surface);
    }

    fn draw_minimap_loading_state(&mut self, client: &Client, surface: &mut Pix2D) {
        if let Some(mapback) = self.media.mapback.as_ref() {
            let mask = &mapback.data;
            let pixels = &mut surface.pixels;
            for i in 0..mask.len().min(pixels.len()) {
                if mask[i] == 0 {
                    pixels[i] = 0;
                }
            }
        }
        self.draw_compass(client, surface);
    }

    fn draw_minimap_frame(
        &mut self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        local_team: u8,
        surface: &mut Pix2D,
    ) {
        let angle = (client.orbit_camera_yaw + client.macro_minimap_angle) & 0x7ff;
        let anchor_x = (player_x / 32) + 48;
        let anchor_y = 464 - (player_z / 32);
        self.draw_minimap_base(client, angle, anchor_x, anchor_y, surface);
        self.draw_minimap_entities(client, player_x, player_z, local_team, angle, surface);
        self.draw_minimap_hint(client, player_x, player_z, angle, surface);
        self.draw_minimap_flag(client, player_x, player_z, angle, surface);
        surface.fill_rect(97, 78, 3, 3, Colour::WHITE);
    }

    fn draw_minimap_base(
        &mut self,
        client: &Client,
        angle: i32,
        anchor_x: i32,
        anchor_y: i32,
        surface: &mut Pix2D,
    ) {
        if let Some(minimap) = self.minimap.as_ref() {
            minimap.scanline_rotate_plot_sprite(
                surface,
                crate::graphics::RotateBlit {
                    x: 25,
                    y: 5,
                    w: 146,
                    h: 151,
                    anchor_x,
                    anchor_y,
                    theta: angle as f64,
                    zoom: client.macro_minimap_zoom + 256,
                },
                &self.minimap_mask_line_offsets,
                &self.minimap_mask_line_lengths,
            );
        }
        self.draw_compass(client, surface);
    }

    fn draw_compass(&self, client: &Client, surface: &mut Pix2D) {
        if let Some(compass) = self.media.compass.as_ref() {
            compass.scanline_rotate_plot_sprite(
                surface,
                crate::graphics::RotateBlit {
                    x: 0,
                    y: 0,
                    w: 33,
                    h: 33,
                    anchor_x: 25,
                    anchor_y: 25,
                    theta: client.orbit_camera_yaw as f64,
                    zoom: 256,
                },
                &self.compass_mask_line_offsets,
                &self.compass_mask_line_lengths,
            );
        }
    }

    fn draw_minimap_entities(
        &mut self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        local_team: u8,
        angle: i32,
        surface: &mut Pix2D,
    ) {
        let rotation = MapRotation::new(angle, client.macro_minimap_zoom + 256);
        self.draw_map_functions(player_x, player_z, rotation, surface);
        self.draw_ground_objects(client, player_x, player_z, rotation, surface);
        self.draw_npc_dots(client, player_x, player_z, rotation, surface);
        self.draw_player_dots(client, player_x, player_z, local_team, rotation, surface);
    }

    fn draw_map_functions(
        &self,
        player_x: i32,
        player_z: i32,
        rotation: MapRotation,
        surface: &mut Pix2D,
    ) {
        for i in 0..self.active_map_function_count as usize {
            let point = (
                self.active_map_function_x[i] * 4 + 2 - (player_x / 32),
                self.active_map_function_z[i] * 4 + 2 - (player_z / 32),
            );
            minimap_draw_dot(
                surface,
                point,
                self.active_map_functions[i].as_ref(),
                self.media.mapback.as_ref(),
                rotation,
            );
        }
    }

    fn draw_ground_objects(
        &self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        rotation: MapRotation,
        surface: &mut Pix2D,
    ) {
        for ltx in 0..BuildArea::SIZE {
            for ltz in 0..BuildArea::SIZE {
                if client.world.as_deref().is_some_and(|world| {
                    world
                        .ground_object_at(client.minusedlevel, ltx, ltz)
                        .is_some()
                }) {
                    let point = (ltx * 4 + 2 - (player_x / 32), ltz * 4 + 2 - (player_z / 32));
                    minimap_draw_dot(
                        surface,
                        point,
                        self.media.mapdots1.as_ref(),
                        self.media.mapback.as_ref(),
                        rotation,
                    );
                }
            }
        }
    }

    fn draw_npc_dots(
        &self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        rotation: MapRotation,
        surface: &mut Pix2D,
    ) {
        for i in 0..client.npc_count as usize {
            let Some(&npc_id) = client.npc_ids.get(i) else {
                break;
            };
            let Some(npc) = client.npc.get(npc_id as usize).and_then(|n| n.as_deref()) else {
                continue;
            };
            let Some(npc_type_id) = npc.r#type else {
                continue;
            };
            if npc.is_ready() && client.cache.npc(npc_type_id).minimap {
                let point = (
                    (npc.x / 32) - (player_x / 32),
                    (npc.z / 32) - (player_z / 32),
                );
                minimap_draw_dot(
                    surface,
                    point,
                    self.media.mapdots2.as_ref(),
                    self.media.mapback.as_ref(),
                    rotation,
                );
            }
        }
    }

    fn draw_player_dots(
        &self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        local_team: u8,
        rotation: MapRotation,
        surface: &mut Pix2D,
    ) {
        for i in 0..client.player_count as usize {
            let Some(&player_id) = client.player_ids.get(i) else {
                break;
            };
            let Some(player) = client
                .players
                .get(player_id as usize)
                .and_then(|player| player.as_deref())
            else {
                continue;
            };
            if !player.is_ready() {
                continue;
            }
            let Some(name) = player.name.as_deref() else {
                continue;
            };
            let point = (
                (player.x / 32) - (player_x / 32),
                (player.z / 32) - (player_z / 32),
            );
            let mapdot = self.player_map_dot(client, player, name, local_team);
            minimap_draw_dot(
                surface,
                point,
                mapdot,
                self.media.mapback.as_ref(),
                rotation,
            );
        }
    }

    fn player_map_dot<'a>(
        &'a self,
        client: &Client,
        player: &ClientPlayer,
        name: &str,
        local_team: u8,
    ) -> Option<&'a Pix32> {
        let mapdots3 = self.media.mapdots3.as_ref();
        let mapdots4 = self.media.mapdots4.as_ref();
        match client.revision().spec().minimap_dot_mode {
            crate::io::MinimapDotMode::NameAndTeamSprite => {
                let is_online_friend = (0..client.friend_count.max(0) as usize).any(|friend| {
                    client.friend_node_id[friend] != 0
                        && client.friend_username[friend].eq_ignore_ascii_case(name)
                });
                if is_online_friend {
                    return mapdots4;
                }
                if local_team != 0 && player.team == local_team {
                    return self
                        .media
                        .sprites_377
                        .as_ref()
                        .and_then(|sprites| sprites.mapdots5.as_ref());
                }
                mapdots3
            }
            mode => {
                let userhash = JString::to_userhash(name) as i64;
                let friend = (0..client.friend_count.max(0) as usize).any(|friend| {
                    client.friend_node_id[friend] != 0 && client.friend_userhash[friend] == userhash
                });
                let friend = if mode == crate::io::MinimapDotMode::FriendHashOrTeam
                    && local_team != 0
                    && player.team != 0
                {
                    local_team == player.team
                } else {
                    friend
                };
                if friend {
                    mapdots4
                } else {
                    mapdots3
                }
            }
        }
    }

    fn draw_minimap_hint(
        &mut self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        angle: i32,
        surface: &mut Pix2D,
    ) {
        if client.hint_type == 0 || client.loop_cycle % 20 >= 10 {
            return;
        }
        let rotation = MapRotation::new(angle, client.macro_minimap_zoom + 256);
        match client.hint_type {
            1 => self.draw_npc_hint(client, player_x, player_z, rotation, surface),
            2 => {
                let point = (
                    (client.hint_tile_x - client.map_build_base_x) * 4 + 2 - (player_x / 32),
                    (client.hint_tile_z - client.map_build_base_z) * 4 + 2 - (player_z / 32),
                );
                minimap_draw_arrow(
                    surface,
                    &self.media,
                    point,
                    self.media.mapmarker2.as_ref(),
                    rotation,
                );
            }
            10 => self.draw_minimap_player_hint(client, player_x, player_z, rotation, surface),
            _ => {}
        }
    }

    fn draw_npc_hint(
        &self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        rotation: MapRotation,
        surface: &mut Pix2D,
    ) {
        if let Some(npc) = client
            .npc
            .get(client.hint_npc as usize)
            .and_then(|n| n.as_ref())
        {
            let point = (
                (npc.x / 32) - (player_x / 32),
                (npc.z / 32) - (player_z / 32),
            );
            minimap_draw_arrow(
                surface,
                &self.media,
                point,
                self.media.mapmarker2.as_ref(),
                rotation,
            );
        }
    }

    fn draw_minimap_player_hint(
        &self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        rotation: MapRotation,
        surface: &mut Pix2D,
    ) {
        if let Some(player) = client
            .players
            .get(client.hint_player as usize)
            .and_then(|p| p.as_ref())
        {
            let point = (
                (player.x / 32) - (player_x / 32),
                (player.z / 32) - (player_z / 32),
            );
            minimap_draw_arrow(
                surface,
                &self.media,
                point,
                self.media.mapmarker2.as_ref(),
                rotation,
            );
        }
    }

    fn draw_minimap_flag(
        &self,
        client: &Client,
        player_x: i32,
        player_z: i32,
        angle: i32,
        surface: &mut Pix2D,
    ) {
        if client.minimap_flag_x == 0 {
            return;
        }
        let point = (
            client.minimap_flag_x * 4 + 2 - (player_x / 32),
            client.minimap_flag_z * 4 + 2 - (player_z / 32),
        );
        minimap_draw_dot(
            surface,
            point,
            self.media.mapmarker1.as_ref(),
            self.media.mapback.as_ref(),
            MapRotation::new(angle, client.macro_minimap_zoom + 256),
        );
    }
}
