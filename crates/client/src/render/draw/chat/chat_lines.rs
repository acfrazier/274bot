use crate::client::client::Client;
use crate::graphics::{Colour, Pix2D};
use crate::render::Renderer;
use crate::util::JString;

struct ChatLine<'a> {
    kind: i32,
    message: &'a str,
    sender: &'a str,
    y: i32,
    modlevel: usize,
}

impl Renderer {
    pub(super) fn draw_chat_lines(&mut self, client: &mut Client, surface: &mut Pix2D) {
        let mut line = 0;
        surface.set_clipping(0, 0, 463, 77);
        for i in 0..100 {
            let message = client.chat_text[i].clone();
            if message.is_empty() {
                continue;
            }
            let (sender, modlevel) = chat_sender(client, i);
            let chat_line = ChatLine {
                kind: client.chat_type[i],
                message: &message,
                sender: &sender,
                y: client.chat_scroll_pos + 70 - line * 14,
                modlevel,
            };
            if self.draw_chat_line(client, surface, &chat_line) {
                line += 1;
            }
        }
        surface.reset_clipping();
        client.chat_scroll_height = (line * 14 + 7).max(78);
        self.draw_scrollbar(
            surface,
            463,
            0,
            client.chat_scroll_height - client.chat_scroll_pos - 77,
            client.chat_scroll_height,
            77,
        );
        self.draw_chat_input(client, surface);
        surface.hline(0, 77, 479, Colour::BLACK);
    }

    fn draw_chat_line(&self, client: &Client, surface: &mut Pix2D, line: &ChatLine<'_>) -> bool {
        match line.kind {
            0 => {
                self.draw_chat_message(surface, line.message, line.y, Colour::BLACK);
                true
            }
            1 | 2
                if line.kind == 1
                    || client.chat_public_mode == 0
                    || (client.chat_public_mode == 1 && client.is_friend(line.sender)) =>
            {
                self.draw_public_chat_line(surface, line);
                true
            }
            3 | 7
                if client.split_private_chat == 0
                    && (line.kind == 7
                        || client.chat_private_mode == 0
                        || (client.chat_private_mode == 1 && client.is_friend(line.sender))) =>
            {
                self.draw_private_chat_line(surface, line);
                true
            }
            4 | 8
                if client.chat_trade_mode == 0
                    || (client.chat_trade_mode == 1 && client.is_friend(line.sender)) =>
            {
                let colour = if line.kind == 4 { 0x800080 } else { 0x7e3200 };
                self.draw_trade_chat_line(surface, line, colour);
                true
            }
            5 if client.split_private_chat == 0 && client.chat_private_mode < 2 => {
                self.draw_chat_message(surface, line.message, line.y, Colour::DARKRED);
                true
            }
            6 if client.split_private_chat == 0 && client.chat_private_mode < 2 => {
                self.draw_outgoing_chat_line(surface, line);
                true
            }
            _ => false,
        }
    }

    fn draw_chat_message(&self, surface: &mut Pix2D, message: &str, y: i32, colour: i32) {
        if !chat_line_visible(y) {
            return;
        }
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(surface, Some(message), 4, y, colour);
        }
    }

    fn draw_public_chat_line(&self, surface: &mut Pix2D, line: &ChatLine<'_>) {
        if !chat_line_visible(line.y) {
            return;
        }
        let mut x = 4;
        self.draw_chat_crown(surface, &mut x, line.y, line.modlevel);
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(
                surface,
                Some(&format!("{}:", line.sender)),
                x,
                line.y,
                Colour::BLACK,
            );
            x += font.string_wid(Some(line.sender)) + 8;
            font.draw_string(surface, Some(line.message), x, line.y, Colour::BLUE);
        }
    }

    fn draw_private_chat_line(&self, surface: &mut Pix2D, line: &ChatLine<'_>) {
        if !chat_line_visible(line.y) {
            return;
        }
        let mut x = 4;
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(surface, Some("From"), x, line.y, Colour::BLACK);
            x += font.string_wid(Some("From "));
        }
        self.draw_chat_crown(surface, &mut x, line.y, line.modlevel);
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(
                surface,
                Some(&format!("{}:", line.sender)),
                x,
                line.y,
                Colour::BLACK,
            );
            x += font.string_wid(Some(line.sender)) + 8;
            font.draw_string(surface, Some(line.message), x, line.y, Colour::DARKRED);
        }
    }

    fn draw_trade_chat_line(&self, surface: &mut Pix2D, line: &ChatLine<'_>, colour: i32) {
        if !chat_line_visible(line.y) {
            return;
        }
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(
                surface,
                Some(&format!("{} {}", line.sender, line.message)),
                4,
                line.y,
                colour,
            );
        }
    }

    fn draw_outgoing_chat_line(&self, surface: &mut Pix2D, line: &ChatLine<'_>) {
        if !chat_line_visible(line.y) {
            return;
        }
        if let Some(font) = self.media.p12.as_ref() {
            let sender = format!("To {}:", line.sender);
            font.draw_string(surface, Some(&sender), 4, line.y, Colour::BLACK);
            font.draw_string(
                surface,
                Some(line.message),
                font.string_wid(Some(&format!("To {}", line.sender))) + 12,
                line.y,
                Colour::DARKRED,
            );
        }
    }

    fn draw_chat_crown(&self, surface: &mut Pix2D, x: &mut i32, y: i32, modlevel: usize) {
        let icon = match modlevel {
            1 => 0,
            2 => 1,
            _ => return,
        };
        if let Some(sprite) = self.media.mod_icons[icon].as_ref() {
            sprite.plot_sprite(surface, *x, y - 12);
        }
        *x += 14;
    }

    fn draw_chat_input(&self, client: &Client, surface: &mut Pix2D) {
        let username = match client.local_player.as_ref().and_then(|p| p.name.as_ref()) {
            Some(name) => name.clone(),
            None => JString::to_screen_name(&client.login_user),
        };
        if let Some(font) = self.media.p12.as_ref() {
            let label = format!("{}:", username);
            font.draw_string(surface, Some(&label), 4, 90, Colour::BLACK);
            let input_x = font.string_wid(Some(&format!("{}: ", username))) + 6;
            font.draw_string(
                surface,
                Some(&format!("{}*", client.chat_input)),
                input_x,
                90,
                Colour::BLUE,
            );
        }
    }
}

fn chat_sender(client: &Client, index: usize) -> (String, usize) {
    let sender = client.chat_username[index].clone();
    if let Some(sender) = sender.strip_prefix("@cr1@") {
        (sender.to_string(), 1)
    } else if let Some(sender) = sender.strip_prefix("@cr2@") {
        (sender.to_string(), 2)
    } else {
        (sender, 0)
    }
}

fn chat_line_visible(y: i32) -> bool {
    y > 0 && y < 110
}
