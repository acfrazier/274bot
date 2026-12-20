use super::super::projection::CHAT_COLOURS;
use super::common::{project_entity, OverlayEntity};
use crate::client::client::Client;
use crate::graphics::{Colour, Pix2D, PixFont};
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

impl Renderer {
    pub(super) fn collect_entity_chat(
        &mut self,
        client: &Client,
        view: &OverlayEntity<'_>,
        index: i32,
        player_count: i32,
    ) -> Result<(), RenderLimit> {
        let entity = view.entity;
        if entity.chat_message.is_none()
            || (index < player_count
                && client.chat_public_mode != 0
                && client.chat_public_mode != 3
                && (client.chat_public_mode != 1
                    || !client.is_friend(view.chat_name.unwrap_or(""))))
        {
            return Ok(());
        }
        let (px, py) = project_entity(self, client, entity, entity.height);
        if px <= -1 || self.chat_count >= 50 {
            return Ok(());
        }
        let Some(b12) = self.media.b12.as_ref() else {
            return Ok(());
        };
        let message = entity.chat_message.as_deref().unwrap_or("");
        let slot = self.chat_count as usize;
        self.chat_width[slot] = b12.string_wid(Some(message)) / 2;
        self.chat_height[slot] = b12.height;
        self.chat_x[slot] = px;
        self.chat_y[slot] = py;
        self.chat_colour[slot] = entity.chat_colour;
        self.chat_effect[slot] = entity.chat_effect;
        self.chat_timer[slot] = entity.chat_timer;
        self.set_chat_message(slot, message)?;
        self.chat_count += 1;
        if client.chat_effects == 0 && entity.chat_effect == 1 && self.chat_count < 50 {
            self.chat_height[self.chat_count as usize] += 10;
            self.chat_y[self.chat_count as usize] += 5;
        }
        if client.chat_effects == 0 && entity.chat_effect == 2 && self.chat_count < 50 {
            self.chat_width[self.chat_count as usize] = 60;
        }
        Ok(())
    }

    pub(super) fn draw_chat_bubbles(&mut self, client: &Client, surface: &mut Pix2D) {
        for i in 0..self.chat_count as usize {
            self.position_chat_bubble(i);
            self.draw_chat_bubble(i, client.chat_effects, surface);
        }
    }

    fn position_chat_bubble(&mut self, i: usize) {
        let x = self.chat_x[i];
        let mut y = self.chat_y[i];
        let pad = self.chat_width[i];
        let hgt = self.chat_height[i];
        let mut sorting = true;
        while sorting {
            sorting = false;
            for j in 0..i {
                if y + 2 > self.chat_y[j] - self.chat_height[j]
                    && y - hgt < self.chat_y[j] + 2
                    && x - pad < self.chat_x[j] + self.chat_width[j]
                    && x + pad > self.chat_x[j] - self.chat_width[j]
                    && self.chat_y[j] - self.chat_height[j] < y
                {
                    y = self.chat_y[j] - self.chat_height[j];
                    sorting = true;
                }
            }
        }
        self.project_x = self.chat_x[i];
        self.chat_y[i] = y;
        self.project_y = y;
    }

    fn draw_chat_bubble(&self, i: usize, chat_effects: i32, surface: &mut Pix2D) {
        if chat_effects != 0 {
            self.draw_global_chat_bubble(i, surface);
        } else {
            self.draw_standard_chat_bubble(i, surface);
        }
    }

    fn draw_global_chat_bubble(&self, i: usize, surface: &mut Pix2D) {
        let Some(b12) = self.media.b12.as_ref() else {
            return;
        };
        let message = self.chats[i].as_str();
        b12.centre_string(
            surface,
            Some(message),
            self.project_x,
            self.project_y + 1,
            Colour::BLACK,
        );
        b12.centre_string(
            surface,
            Some(message),
            self.project_x,
            self.project_y,
            Colour::YELLOW,
        );
    }

    fn draw_standard_chat_bubble(&self, i: usize, surface: &mut Pix2D) {
        let colour = self.chat_bubble_colour(i);
        if let Some(b12) = self.media.b12.as_ref() {
            self.draw_chat_effect(b12, i, colour, surface);
        }
    }

    fn chat_bubble_colour(&self, i: usize) -> i32 {
        let mut colour = Colour::YELLOW;
        if (0..6).contains(&self.chat_colour[i]) {
            colour = CHAT_COLOURS[self.chat_colour[i] as usize];
        }
        special_chat_colour(
            self.chat_colour[i],
            self.chat_timer[i],
            self.scene_cycle,
            colour,
        )
    }

    fn draw_chat_effect(&self, b12: &PixFont, i: usize, colour: i32, surface: &mut Pix2D) {
        let message = self.chats[i].as_str();
        match self.chat_effect[i] {
            1 => {
                b12.centre_string_wave(
                    surface,
                    Some(message),
                    self.project_x,
                    self.project_y + 1,
                    Colour::BLACK,
                    self.scene_cycle,
                );
                b12.centre_string_wave(
                    surface,
                    Some(message),
                    self.project_x,
                    self.project_y,
                    colour,
                    self.scene_cycle,
                );
            }
            2 => self.draw_sliding_chat_bubble(b12, i, message, colour, surface),
            _ => {
                b12.centre_string(
                    surface,
                    Some(message),
                    self.project_x,
                    self.project_y + 1,
                    Colour::BLACK,
                );
                b12.centre_string(
                    surface,
                    Some(message),
                    self.project_x,
                    self.project_y,
                    colour,
                );
            }
        }
    }

    fn draw_sliding_chat_bubble(
        &self,
        b12: &PixFont,
        i: usize,
        message: &str,
        colour: i32,
        surface: &mut Pix2D,
    ) {
        let w = b12.string_wid(Some(message));
        let offset_x = (150 - self.chat_timer[i]) * (w + 100) / 150;
        surface.set_clipping(self.project_x - 50, 0, self.project_x + 50, 334);
        b12.draw_string(
            surface,
            Some(message),
            self.project_x + 50 - offset_x,
            self.project_y + 1,
            Colour::BLACK,
        );
        b12.draw_string(
            surface,
            Some(message),
            self.project_x + 50 - offset_x,
            self.project_y,
            colour,
        );
        surface.reset_clipping();
    }
}

fn special_chat_colour(kind: i32, timer: i32, scene_cycle: i32, base: i32) -> i32 {
    match kind {
        6 => pulsing_colour(scene_cycle, Colour::RED, Colour::YELLOW),
        7 => pulsing_colour(scene_cycle, Colour::BLUE, Colour::CYAN),
        8 => pulsing_colour(scene_cycle, 0xb000, 0x80ff80),
        9 => animated_chat_colour(timer, 9),
        10 => animated_chat_colour(timer, 10),
        11 => animated_chat_colour(timer, 11),
        _ => base,
    }
}

fn pulsing_colour(scene_cycle: i32, active: i32, inactive: i32) -> i32 {
    if scene_cycle % 20 < 10 {
        active
    } else {
        inactive
    }
}

fn animated_chat_colour(timer: i32, kind: i32) -> i32 {
    let delta = 150 - timer;
    match (kind, delta) {
        (9, delta) if delta < 50 => delta * 1280 + Colour::RED,
        (9, delta) if delta < 100 => Colour::YELLOW - (delta - 50) * 327680,
        (9, delta) if delta < 150 => (delta - 100) * 5 + Colour::GREEN,
        (10, delta) if delta < 50 => delta * 5 + Colour::RED,
        (10, delta) if delta < 100 => Colour::MAGENTA - (delta - 50) * 327680,
        (10, delta) if delta < 150 => (delta - 100) * 327680 + Colour::BLUE - (delta - 100) * 5,
        (11, delta) if delta < 50 => Colour::WHITE - delta * 327685,
        (11, delta) if delta < 100 => (delta - 50) * 327685 + Colour::GREEN,
        (11, delta) if delta < 150 => Colour::WHITE - (delta - 100) * 327680,
        _ => Colour::YELLOW,
    }
}
