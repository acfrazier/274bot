use super::common::{project_entity, OverlayEntity};
use crate::client::client::Client;
use crate::dash3d::ClientEntity;
use crate::graphics::{Colour, Pix2D};
use crate::render::Renderer;

impl Renderer {
    pub(super) fn draw_entity_header(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        index: i32,
        player_count: i32,
        surface: &mut Pix2D,
    ) {
        if index >= player_count {
            self.draw_npc_header(client, view, index, player_count, surface);
        } else {
            self.draw_player_header(client, view, index, surface);
        }
    }

    fn draw_npc_header(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        index: i32,
        player_count: i32,
        surface: &mut Pix2D,
    ) {
        let Some(&npc_id) = client.npc_ids.get((index - player_count) as usize) else {
            return;
        };
        if let Some(npc_type) = view.npc_type {
            self.draw_npc_headicon(client, view.entity, npc_type, surface);
        }
        if client.hint_type == 1 && client.hint_npc == npc_id && client.loop_cycle % 20 < 10 {
            self.draw_hint_crown(client, view.entity, 0, 2, 28, surface);
        }
    }

    fn draw_npc_headicon(
        &mut self,
        client: &Client,
        entity: &ClientEntity,
        npc_type: usize,
        surface: &mut Pix2D,
    ) {
        if npc_type >= client.cache.npcs.len() {
            return;
        }
        let headicon = client.cache.npc(npc_type).headicon;
        let spec = client.revision().spec();
        if headicon < 0 || headicon as usize >= spec.headicon_count {
            return;
        }
        let (px, py) = project_entity(self, client, entity, entity.height + 15);
        if px <= -1 {
            return;
        }
        let sprite = if spec.uses_split_377_media {
            self.media.sprites_377.as_ref().and_then(|sprites| {
                sprites
                    .headicons_prayer
                    .get(headicon as usize)
                    .and_then(Option::as_ref)
            })
        } else {
            self.media
                .headicons
                .get(headicon as usize)
                .and_then(Option::as_ref)
        };
        if let Some(sprite) = sprite {
            sprite.plot_sprite(surface, px - 12, py - 30);
        }
    }

    fn draw_player_header(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        index: i32,
        surface: &mut Pix2D,
    ) {
        let y = if client.revision().spec().uses_split_377_media {
            self.draw_377_player_icons(client, view, surface)
        } else if view.headicons != 0 {
            self.draw_legacy_player_icons(client, view.entity, view.headicons, surface)
        } else {
            30
        };
        if index >= 0
            && client.hint_type == 10
            && client.player_ids.get(index as usize) == Some(&client.hint_player)
        {
            self.draw_player_hint(client, view.entity, y, surface);
        }
    }

    fn draw_377_player_icons(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        surface: &mut Pix2D,
    ) -> i32 {
        let mut y = 30;
        if view.pk_icon_377 == -1 && view.prayer_icon_377 == -1 {
            return y;
        }
        let (px, py) = project_entity(self, client, view.entity, view.entity.height + 15);
        if px <= -1 {
            return y;
        }
        if view.pk_icon_377 != -1 {
            if view.pk_icon_377 >= 0 {
                if let Some(sprite) = self.media.sprites_377.as_ref().and_then(|sprites| {
                    sprites
                        .headicons_pk
                        .get(view.pk_icon_377 as usize)
                        .and_then(Option::as_ref)
                }) {
                    sprite.plot_sprite(surface, px - 12, py - y);
                }
            }
            y += 25;
        }
        if view.prayer_icon_377 != -1 {
            if view.prayer_icon_377 >= 0 {
                if let Some(sprite) = self.media.sprites_377.as_ref().and_then(|sprites| {
                    sprites
                        .headicons_prayer
                        .get(view.prayer_icon_377 as usize)
                        .and_then(Option::as_ref)
                }) {
                    sprite.plot_sprite(surface, px - 12, py - y);
                }
            }
            y += 25;
        }
        y
    }

    fn draw_legacy_player_icons(
        &mut self,
        client: &Client,
        entity: &ClientEntity,
        headicons: u8,
        surface: &mut Pix2D,
    ) -> i32 {
        let (px, py) = project_entity(self, client, entity, entity.height + 15);
        if px <= -1 {
            return 30;
        }
        let mut y = 30;
        for icon in 0..8 {
            if headicons & (1 << icon) != 0 {
                if let Some(sprite) = self
                    .media
                    .headicons
                    .get(icon as usize)
                    .and_then(Option::as_ref)
                {
                    sprite.plot_sprite(surface, px - 12, py - y);
                }
                y -= 25;
            }
        }
        y
    }

    fn draw_player_hint(
        &mut self,
        client: &Client,
        entity: &ClientEntity,
        y: i32,
        surface: &mut Pix2D,
    ) {
        let (px, py) = project_entity(self, client, entity, entity.height + 15);
        if px <= -1 {
            return;
        }
        let hint = if client.revision().spec().uses_split_377_media {
            self.media.headicons_hint[1].as_ref()
        } else {
            self.media.headicons.get(7).and_then(Option::as_ref)
        };
        if let Some(sprite) = hint {
            sprite.plot_sprite(surface, px - 12, py - y);
        }
    }

    fn draw_hint_crown(
        &mut self,
        client: &Client,
        entity: &ClientEntity,
        hint_index: usize,
        legacy_index: usize,
        offset: i32,
        surface: &mut Pix2D,
    ) {
        let (px, py) = project_entity(self, client, entity, entity.height + 15);
        if px <= -1 {
            return;
        }
        let hint = if client.revision().spec().uses_split_377_media {
            self.media.headicons_hint[hint_index].as_ref()
        } else {
            self.media
                .headicons
                .get(legacy_index)
                .and_then(Option::as_ref)
        };
        if let Some(sprite) = hint {
            sprite.plot_sprite(surface, px - 12, py - offset);
        }
    }

    pub(super) fn draw_entity_health(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        surface: &mut Pix2D,
    ) {
        let entity = view.entity;
        if entity.combat_cycle <= client.loop_cycle {
            return;
        }
        let (px, py) = project_entity(self, client, entity, entity.height + 15);
        if px <= -1 {
            return;
        }
        let mut width = entity.health * 30 / entity.total_health;
        if width > 30 {
            width = 30;
        }
        surface.fill_rect(px - 15, py - 3, width, 5, Colour::GREEN);
        surface.fill_rect(px - 15 + width, py - 3, 30 - width, 5, Colour::RED);
    }

    pub(super) fn draw_entity_hitmarks(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        surface: &mut Pix2D,
    ) {
        let entity = view.entity;
        for i in 0..4 {
            if entity.damage_cycles[i] > client.loop_cycle {
                self.draw_hitmark(client, entity, i, surface);
            }
        }
    }

    fn draw_hitmark(
        &mut self,
        client: &Client,
        entity: &ClientEntity,
        index: usize,
        surface: &mut Pix2D,
    ) {
        let (mut px, mut py) = project_entity(self, client, entity, entity.height / 2);
        if px <= -1 {
            return;
        }
        if index == 1 {
            py -= 20;
        }
        if index == 2 {
            px -= 15;
            py -= 10;
        }
        if index == 3 {
            px += 15;
            py -= 10;
        }
        if let Some(sprite) = self
            .media
            .hitmarks
            .get(entity.damage_types[index] as usize)
            .and_then(Option::as_ref)
        {
            sprite.plot_sprite(surface, px - 12, py - 12);
        }
        if let Some(p11) = self.media.p11.as_ref() {
            let text = format!("{}", entity.damage_values[index]);
            p11.centre_string(surface, Some(&text), px, py + 4, Colour::BLACK);
            p11.centre_string(surface, Some(&text), px - 1, py + 3, Colour::WHITE);
        }
    }
}
