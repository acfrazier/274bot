mod animation;
mod drawing;
mod inventory;
mod model;
mod script;

use crate::client::client::Client;
use crate::config::if_type::{default_mut, ComponentType, IfTypeMut, IfTypeView};
use crate::graphics::Pix2D;
use crate::render::budget::RenderLimit;
use crate::render::Renderer;
use script::inf;

struct ChildFrame {
    x: i32,
    y: i32,
    clip: (i32, i32, i32, i32),
}

struct ChildLocator {
    id: i32,
    index: usize,
}

struct LayerState<'a> {
    scroll: &'a mut i32,
    scroll_height: i32,
    viewport_height: i32,
}

struct InterfaceLayer {
    com_id: i32,
    x: i32,
    y: i32,
    scroll_y: i32,
    width: i32,
    height: i32,
    layer_sh: i32,
    base_scroll: i32,
    layer_scroll: i32,
    clip: (i32, i32, i32, i32),
    ifaces: std::sync::Arc<Vec<Option<Box<crate::config::if_type::IfType>>>>,
}

impl InterfaceLayer {
    fn draw(
        &mut self,
        renderer: &mut Renderer,
        client: &mut Client,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let Some(children_len) = self.children_len() else {
            return Ok(());
        };
        surface.set_clipping(self.x, self.y, self.x + self.width, self.y + self.height);
        for index in 0..children_len {
            self.draw_child(renderer, client, index, surface)?;
        }
        Ok(())
    }

    fn draw_child(
        &mut self,
        renderer: &mut Renderer,
        client: &mut Client,
        index: usize,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let Some((child_id, child_x, child_y)) = self.child_offsets(index) else {
            return Ok(());
        };
        let child_index = child_id as usize;
        client.client_component(child_id);
        let Some(child_header) = client.if_(child_index).map(|child| {
            (
                child.r#type,
                child.x,
                child.y,
                child.scroll_pos,
                child.scroll_height,
                child.height,
            )
        }) else {
            return Ok(());
        };
        let frame = ChildFrame {
            x: child_x + self.x + child_header.1,
            y: child_y + self.y - self.scroll_y + child_header.2,
            clip: self.clip,
        };
        let locator = ChildLocator {
            id: child_id,
            index: child_index,
        };
        // Recurse into nested layers without holding an `Arc` clone of
        // `client.ifaces_mut`, so child `client_component` / `overlay_mut`
        // calls keep unique `Arc` ownership instead of copy-on-write cloning
        // the entire overlay table.
        if child_header.0 == ComponentType::TYPE_LAYER {
            return renderer.draw_layer_child(
                client,
                locator,
                (child_header.3, child_header.4, child_header.5),
                frame,
                surface,
            );
        }
        let ifaces = client.ifaces.clone();
        let ifaces_mut = client.ifaces_mut.clone();
        let base = ifaces.get(child_index).and_then(|o| o.as_deref());
        let ov: &IfTypeMut = match ifaces_mut.get(child_index).and_then(|o| o.as_deref()) {
            Some(ov) => ov,
            None => default_mut(),
        };
        let Some(child) = base.map(|base| IfTypeView::new(base, ov)) else {
            return Ok(());
        };
        renderer.draw_interface_child(
            client,
            &child,
            frame,
            surface,
            LayerState {
                scroll: &mut self.layer_scroll,
                scroll_height: self.layer_sh,
                viewport_height: self.height,
            },
        )
    }

    fn children_len(&self) -> Option<usize> {
        let base = self.base_com()?;
        let children = base.children.as_ref()?;
        Some(children.len())
    }

    fn child_offsets(&self, index: usize) -> Option<(i32, i32, i32)> {
        let base = self.base_com()?;
        let children = base.children.as_deref()?;
        let child_x = base.child_x.as_deref().unwrap_or(&[]);
        let child_y = base.child_y.as_deref().unwrap_or(&[]);
        Some((children[index], child_x[index], child_y[index]))
    }

    fn base_com(&self) -> Option<&crate::config::if_type::IfType> {
        self.ifaces
            .get(self.com_id as usize)
            .and_then(|component| component.as_deref())
    }
}

impl Renderer {
    /// `drawInterface` from client-ts (9900) for the 2D component types:
    /// recurse `TYPE_LAYER` children (drawing a scrollbar after a layer
    /// whose `scroll_height` exceeds its height), draw `TYPE_RECT`
    /// fill/outline, `TYPE_TEXT` with the font at `com.font` index 0-3
    /// (p11/p12/b12/q8) and the `%1`-`%5` `getIfVar` substitution,
    /// `TYPE_GRAPHIC` from its `media` sprite, `TYPE_INV` item icons +
    /// stack counts (Java Client.java 9746-9820), `TYPE_INV_TEXT`
    /// object-name grids (Java Client.java 9972-9994), and `TYPE_MODEL`
    /// (Java Client.java 9944-9970, via `get_temp_model` + `objRender`).
    /// The caller binds `pix3d` to the target surface once
    /// (`set_clipping`); the `clientComponent` scripts load with Task 14.
    pub fn draw_interface(
        &mut self,
        client: &mut Client,
        com_id: i32,
        x: i32,
        y: i32,
        scroll_y: i32,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let Some(com) = client.if_(com_id as usize) else {
            return Ok(());
        };
        // TS 9901-9905: only TYPE_LAYER draws; a hidden layer still draws
        // while its id is hovered (the `over*ComId` pointer state).
        if com.r#type != ComponentType::TYPE_LAYER
            || (com.hide
                && client.over_main_com_id != com.id
                && client.over_side_com_id != com.id
                && client.over_chat_com_id != com.id)
        {
            return Ok(());
        }
        let (width, height) = client.interface_layer_size(com_id, com.width, com.height);
        // The dragged icon autoscrolls the layer holding the TYPE_INV
        // (TS 9990-10017); track the live scroll here and write it back
        // after the children loop (the `com` borrow must end first).
        let base_scroll = com.scroll_pos;
        let layer_sh = com.scroll_height;
        let clip = (
            surface.clip_min_x,
            surface.clip_min_y,
            surface.clip_max_x,
            surface.clip_max_y,
        );
        let mut layer = InterfaceLayer {
            com_id,
            x,
            y,
            scroll_y,
            width,
            height,
            layer_sh,
            base_scroll,
            layer_scroll: base_scroll,
            clip,
            ifaces: std::sync::Arc::clone(&client.ifaces),
        };
        layer.draw(self, client, surface)?;
        // write back the drag-autoscrolled layer scroll (TS 9990-10017).
        if layer.layer_scroll != layer.base_scroll {
            if let Some(c) = client.overlay_mut(com_id as usize) {
                c.scroll_pos = layer.layer_scroll;
            }
        }
        surface.set_clipping(clip.0, clip.1, clip.2, clip.3);
        Ok(())
    }

    fn draw_layer_child(
        &mut self,
        client: &mut Client,
        locator: ChildLocator,
        scroll_bounds: (i32, i32, i32),
        frame: ChildFrame,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let child_id = locator.id;
        let child_index = locator.index;
        let child_x = frame.x;
        let child_y = frame.y;
        let clip = frame.clip;
        let (initial_scroll_pos, scroll_height, height) = scroll_bounds;
        let mut scroll_pos = initial_scroll_pos;
        if scroll_pos > scroll_height - height {
            scroll_pos = scroll_height - height;
        }
        if scroll_pos < 0 {
            scroll_pos = 0;
        }
        if scroll_pos != initial_scroll_pos {
            if let Some(c) = client.overlay_mut(child_index) {
                c.scroll_pos = scroll_pos;
            }
        }
        if let Err(error) =
            self.draw_interface(client, child_id, child_x, child_y, scroll_pos, surface)
        {
            surface.set_clipping(clip.0, clip.1, clip.2, clip.3);
            return Err(error);
        }
        let (child_w, child_h, child_sh) = client
            .if_(child_index)
            .map(|c| (c.width, c.height, c.scroll_height))
            .unwrap_or((0, 0, 0));
        if child_sh > child_h {
            self.draw_scrollbar(
                surface,
                child_x + child_w,
                child_y,
                scroll_pos,
                child_sh,
                child_h,
            );
        }
        Ok(())
    }

    fn draw_rect_child(
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        client: &Client,
        surface: &mut Pix2D,
    ) {
        let hovered = client.over_main_com_id == child.id
            || client.over_side_com_id == child.id
            || client.over_chat_com_id == child.id;
        let colour = if Renderer::get_if_active(client, child.id) {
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
        if child.trans == 0 {
            if child.fill {
                surface.fill_rect(child_x, child_y, child.width, child.height, colour);
            } else {
                surface.draw_rect(child_x, child_y, child.width, child.height, colour);
            }
        } else if child.fill {
            surface.fill_rect_trans(
                child_x,
                child_y,
                child.width,
                child.height,
                colour,
                256 - (child.trans & 0xff),
            );
        } else {
            surface.draw_rect(child_x, child_y, child.width, child.height, colour);
            surface.draw_rect_trans(
                child_x,
                child_y,
                child.width,
                child.height,
                colour,
                256 - (child.trans & 0xff),
            );
        }
    }

    fn substitute_interface_vars(client: &Client, com_id: i32, text: &mut String) {
        if !text.contains('%') {
            return;
        }
        for n in 0..5 {
            let token = format!("%{}", n + 1);
            while let Some(index) = text.find(token.as_str()) {
                let value = Renderer::get_if_var(client, com_id, n).unwrap_or(-2);
                *text = format!("{}{}{}", &text[..index], inf(value), &text[index + 2..]);
            }
        }
    }

    fn draw_inventory_child(
        &mut self,
        client: &mut Client,
        child: &IfTypeView<'_>,
        frame: ChildFrame,
        surface: &mut Pix2D,
        layer: LayerState<'_>,
    ) -> Result<(), RenderLimit> {
        self.draw_inventory_grid(client, child, frame, surface, layer)
    }

    fn draw_inventory_text_child(
        &self,
        client: &Client,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        surface: &mut Pix2D,
    ) {
        self.draw_inventory_text_grid(client, child, child_x, child_y, surface);
    }

    fn draw_model_child(
        &mut self,
        client: &Client,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        surface: &mut Pix2D,
        clip: (i32, i32, i32, i32),
    ) -> Result<(), RenderLimit> {
        model::draw_model(
            self,
            client,
            child,
            model::ModelPlacement {
                x: child_x,
                y: child_y,
                clip,
            },
            surface,
        )
    }

    /// `drawScrollbar` from client-ts (10331-10355): the `scrollbar` cap
    /// sprites at `x, y` and `x, y+height-16`, the `0x23201b` track fill,
    /// and the grip with its highlight/lowlight edges. Missing cap sprites
    /// (`scrollbar1`/`scrollbar2` are `None` without the `media` pack) skip
    /// the two Pix8 plots; the track and grip always fill.
    pub fn draw_scrollbar(
        &mut self,
        surface: &mut Pix2D,
        x: i32,
        y: i32,
        scroll_y: i32,
        scroll_height: i32,
        height: i32,
    ) {
        if let Some(sprite) = &self.media.scrollbar1 {
            sprite.plot_sprite(surface, x, y);
        }
        if let Some(sprite) = &self.media.scrollbar2 {
            sprite.plot_sprite(surface, x, y + height - 16);
        }
        surface.fill_rect(x, y + 16, 16, height - 32, 0x23201b);
        let mut grip_size = ((height - 32) * height) / scroll_height;
        if grip_size < 8 {
            grip_size = 8;
        }
        let grip_y = ((height - grip_size - 32) * scroll_y) / (scroll_height - height);
        surface.fill_rect(x, y + grip_y + 16, 16, grip_size, 0x4d4233);
        surface.vline(x, y + grip_y + 16, grip_size, 0x766654);
        surface.vline(x + 1, y + grip_y + 16, grip_size, 0x766654);
        surface.hline(x, y + grip_y + 16, 16, 0x766654);
        surface.hline(x, y + grip_y + 17, 16, 0x766654);
        surface.vline(x + 15, y + grip_y + 16, grip_size, 0x332d25);
        surface.vline(x + 14, y + grip_y + 17, grip_size - 1, 0x332d25);
        surface.hline(x, y + grip_y + grip_size + 15, 16, 0x332d25);
        surface.hline(x + 1, y + grip_y + grip_size + 14, 15, 0x332d25);
    }
}
