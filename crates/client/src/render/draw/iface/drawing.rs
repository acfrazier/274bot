use super::{ChildFrame, ChildLocator, LayerState};
use crate::client::client::Client;
use crate::config::if_type::{ButtonType, ComponentType, IfTypeView};
use crate::graphics::Pix2D;
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

impl Renderer {
    pub(super) fn draw_interface_child(
        &mut self,
        client: &mut Client,
        locator: ChildLocator,
        child: &IfTypeView<'_>,
        frame: ChildFrame,
        surface: &mut Pix2D,
        layer: LayerState<'_>,
    ) -> Result<(), RenderLimit> {
        match child.r#type {
            ComponentType::TYPE_LAYER => {
                self.draw_layer_child(client, locator, child, frame, surface, layer)
            }
            ComponentType::TYPE_RECT => {
                Self::draw_rect_child(child, frame.x, frame.y, client, surface);
                Ok(())
            }
            ComponentType::TYPE_TEXT => {
                self.draw_text_child(client, child, frame.x, frame.y, surface);
                Ok(())
            }
            ComponentType::TYPE_GRAPHIC => {
                self.draw_graphic_child(client, child, frame.x, frame.y, surface)
            }
            ComponentType::TYPE_INV => {
                self.draw_inventory_child(client, child, frame, surface, layer)
            }
            ComponentType::TYPE_INV_TEXT => {
                self.draw_inventory_text_child(client, child, frame.x, frame.y, surface);
                Ok(())
            }
            ComponentType::TYPE_MODEL => {
                self.draw_model_child(client, child, frame.x, frame.y, surface, frame.clip)
            }
            _ => Ok(()),
        }
    }

    pub(super) fn draw_text_child(
        &self,
        client: &mut Client,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        surface: &mut Pix2D,
    ) {
        let active = Renderer::get_if_active(client, child.id);
        let mut text = interface_text(client, child, active);
        let colour = interface_colour(client, child, active, surface.width);
        Self::substitute_interface_vars(client, child.id, &mut text);
        let Some(font) = self.interface_font(child.font) else {
            return;
        };
        draw_interface_lines(
            font,
            surface,
            child,
            InterfaceTextLayout {
                x: child_x,
                y: child_y,
                colour,
                text: &text,
            },
        );
    }

    pub(super) fn draw_graphic_child(
        &mut self,
        client: &Client,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let graphic_name =
            if Renderer::get_if_active(client, child.id) && !child.graphic2_name.is_empty() {
                child.graphic2_name.as_str()
            } else {
                child.graphic_name
            };
        if let Some((name, index)) = graphic_name.rsplit_once(',') {
            if let Ok(index) = index.trim().parse::<i32>() {
                if let Some(sprite) =
                    self.graphic_sprites
                        .get(client.resource_cache_dir(), name, index)?
                {
                    sprite.plot_sprite(surface, child_x, child_y);
                }
            }
        }
        Ok(())
    }

    pub(super) fn interface_font(&self, index: i32) -> Option<&crate::graphics::PixFont> {
        match index {
            1 => self.media.p12.as_ref(),
            2 => self.media.b12.as_ref(),
            3 => self.media.q8.as_ref(),
            _ => self.media.p11.as_ref(),
        }
    }
}

fn interface_text(client: &Client, child: &IfTypeView<'_>, active: bool) -> String {
    let mut text = child.text.to_string();
    if active && !child.text2.is_empty() {
        text.clone_from(&child.text2);
    }
    if child.button_type == ButtonType::BUTTON_CONTINUE && client.resumed_pause_button {
        text = "Please wait...".into();
    }
    text
}

fn interface_colour(
    client: &Client,
    child: &IfTypeView<'_>,
    active: bool,
    surface_width: i32,
) -> i32 {
    let hovered = client.over_main_com_id == child.id
        || client.over_side_com_id == child.id
        || client.over_chat_com_id == child.id;
    let mut colour = if active {
        if hovered && child.colour2_over != 0 {
            child.colour2_over
        } else {
            child.colour2
        }
    } else if hovered && child.colour_over != 0 {
        child.colour_over
    } else {
        child.colour
    };
    if child.button_type == ButtonType::BUTTON_CONTINUE && client.resumed_pause_button {
        colour = child.colour;
    }
    if surface_width == 479 {
        if colour == 0xffff00 {
            colour = 0x0000ff;
        }
        if colour == 0x00c000 {
            colour = 0xffffff;
        }
    }
    colour
}

struct InterfaceTextLayout<'a> {
    x: i32,
    y: i32,
    colour: i32,
    text: &'a str,
}

fn draw_interface_lines(
    font: &crate::graphics::PixFont,
    surface: &mut Pix2D,
    child: &IfTypeView<'_>,
    layout: InterfaceTextLayout<'_>,
) {
    let InterfaceTextLayout { x, y, colour, text } = layout;
    let mut line_y = y + font.height;
    let mut rem = text;
    while !rem.is_empty() {
        let (split, rest) = match rem.find("\\n") {
            Some(nl) => (&rem[..nl], &rem[nl + 2..]),
            None => (rem, ""),
        };
        if child.centre {
            font.centre_string_tag(
                surface,
                split,
                x + child.width / 2,
                line_y,
                colour,
                child.shadow,
            );
        } else {
            font.draw_string_tag(surface, split, x, line_y, colour, child.shadow);
        }
        line_y += font.height;
        rem = rest;
    }
}
