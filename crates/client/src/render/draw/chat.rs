use crate::client::client::Client;
use crate::graphics::{Colour, Pix2D};
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

mod chat_lines;

impl Renderer {
    /// `drawChat` from client-ts (11125): plot `chatback` into `area_chat`,
    /// then the social prompt (TS 11133-11135), the enter-amount prompt
    /// (TS 11136-11138) or the plain chat branch (TS 11149-11267): clip
    /// (0,0,463,77), the 100 chat lines as
    /// TS 11152-11244, the `username:` + `chat_input + '*'` input line at
    /// y=90, and the `hline` at 77; blit at (17, 357). Deviations: a chat
    /// modal or tutorial interface (TS 11142-11146) draws into `area_chat`
    /// in place of the plain chat; the `modIcons`/`drawScrollbar` sprites
    /// load with Task 14, and the trailing `areaGame.setPixels()` is a
    /// no-op here (no global Pix2D target).
    pub(crate) fn draw_chat(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        let mut chat = self.area_chat.take();
        let mut render_error = None;
        if let Some(chat) = chat.as_mut() {
            let w = chat.width;
            let h = chat.height;
            let mut surface = Pix2D::with_pixels(&mut chat.pixels, w, h);
            if let Some(chatback) = &self.media.chatback {
                chatback.plot_sprite(&mut surface, 0, 0);
            }
            let mut handled = false;
            match self.draw_chat_alternative(client, &mut surface) {
                Ok(value) => handled = value,
                Err(error) => render_error = Some(error),
            }
            if !handled && render_error.is_none() {
                self.draw_chat_lines(client, &mut surface);
            }
            if render_error.is_none() && client.is_menu_open && client.menu_area == 2 {
                self.draw_minimenu(client, &mut surface);
            }
        }

        self.area_chat = chat;
        if let Some(error) = render_error {
            return Err(error);
        }
        if let Some(chat) = self.area_chat.as_ref() {
            chat.blit_into(&mut self.draw_area, 17, 357);
        }
        Ok(())
    }

    fn draw_chat_alternative(
        &mut self,
        client: &mut Client,
        surface: &mut Pix2D,
    ) -> Result<bool, RenderLimit> {
        if client.social_input_open {
            self.draw_social_prompt(client, surface);
            return Ok(true);
        }
        if client.dialog_input_open {
            self.draw_dialog_prompt(client, surface);
            return Ok(true);
        }
        if client.revision().spec().has_legacy_tutorial_overlay && client.tut_com_message.is_some()
        {
            self.draw_tutorial_prompt(client, surface);
            return Ok(true);
        }
        if client.chat_modal_id != -1 {
            self.pix3d.set_clipping(surface.width, surface.height);
            self.draw_interface(client, client.chat_modal_id, 0, 0, 0, surface)?;
            return Ok(true);
        }
        if client.tut_com_id != -1 {
            self.pix3d.set_clipping(surface.width, surface.height);
            self.draw_interface(client, client.tut_com_id, 0, 0, 0, surface)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn draw_social_prompt(&self, client: &Client, surface: &mut Pix2D) {
        if let Some(b12) = self.media.b12.as_ref() {
            b12.centre_string(
                surface,
                Some(&client.social_input_header),
                239,
                40,
                Colour::BLACK,
            );
            b12.centre_string(
                surface,
                Some(&format!("{}*", client.social_input)),
                239,
                60,
                Colour::DARKBLUE,
            );
        }
    }

    fn draw_dialog_prompt(&self, client: &Client, surface: &mut Pix2D) {
        if let Some(b12) = self.media.b12.as_ref() {
            let prompt = if client.name_dialog_open_377() {
                "Enter name:"
            } else {
                "Enter amount:"
            };
            b12.centre_string(surface, Some(prompt), 239, 40, Colour::BLACK);
            b12.centre_string(
                surface,
                Some(&format!("{}*", client.dialog_input)),
                239,
                60,
                Colour::DARKBLUE,
            );
        }
    }

    fn draw_tutorial_prompt(&self, client: &Client, surface: &mut Pix2D) {
        if let Some(b12) = self.media.b12.as_ref() {
            b12.centre_string(
                surface,
                client.tut_com_message.as_deref(),
                239,
                40,
                Colour::BLACK,
            );
            b12.centre_string(
                surface,
                Some("Click to continue"),
                239,
                60,
                Colour::DARKBLUE,
            );
        }
    }
}
