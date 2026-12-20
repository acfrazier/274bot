use super::{ChildFrame, LayerState};
use crate::client::client::Client;
use crate::config::if_type::IfTypeView;
use crate::config::obj_type::BudgetedSprite;
use crate::config::ObjType;
use crate::graphics::{Pix2D, Pix32};
use crate::render::budget::{RenderBudget, RenderLimit};
use crate::render::Renderer;

struct InventoryItem {
    id: i32,
    count: i32,
    slot: i32,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
}

struct InventoryTextSlot {
    id: i32,
    count: i32,
    child_x: i32,
    child_y: i32,
    row: i32,
    col: i32,
}

struct InventorySprite {
    budgeted: Option<BudgetedSprite>,
    legacy: Option<Pix32>,
}

impl InventorySprite {
    fn pix32(&self) -> Option<&Pix32> {
        self.budgeted
            .as_ref()
            .map(|sprite| sprite.pix32())
            .or(self.legacy.as_ref())
    }
}

impl Renderer {
    pub(super) fn draw_inventory_grid(
        &mut self,
        client: &mut Client,
        child: &IfTypeView<'_>,
        frame: ChildFrame,
        surface: &mut Pix2D,
        mut layer: LayerState<'_>,
    ) -> Result<(), RenderLimit> {
        let Some(link_obj_type) = &child.link_obj_type else {
            return Ok(());
        };
        let Some(link_obj_number) = &child.link_obj_number else {
            return Ok(());
        };
        let mut slot = 0;
        for row in 0..child.height {
            for col in 0..child.width {
                let (x, y) = inventory_slot_position(child, &frame, row, col, slot);
                if link_obj_type.get(slot as usize).copied().unwrap_or(0) > 0 {
                    let item = InventoryItem {
                        id: link_obj_type[slot as usize] - 1,
                        count: link_obj_number[slot as usize],
                        slot,
                        x,
                        y,
                        dx: 0,
                        dy: 0,
                    };
                    self.draw_inventory_item(client, child, item, surface, &mut layer)?;
                } else if slot < 20 {
                    self.draw_inventory_background(client, child, slot, x, y, surface)?;
                }
                slot += 1;
            }
        }
        Ok(())
    }

    fn draw_inventory_item(
        &mut self,
        client: &mut Client,
        child: &IfTypeView<'_>,
        mut item: InventoryItem,
        surface: &mut Pix2D,
        layer: &mut LayerState<'_>,
    ) -> Result<(), RenderLimit> {
        if !inventory_slot_visible(client, surface, item.slot, item.x, item.y) {
            return Ok(());
        }
        let outline = inventory_outline(client, child, item.slot);
        let sprite = self.inventory_sprite(client, item.id, outline, item.count)?;
        if let Some(sprite) = sprite.pix32() {
            self.draw_inventory_sprite(client, child, sprite, &mut item, surface, layer);
        }
        Ok(())
    }

    fn inventory_sprite(
        &mut self,
        client: &Client,
        id: i32,
        outline: i32,
        count: i32,
    ) -> Result<InventorySprite, RenderLimit> {
        let scoped_budget = RenderBudget::is_scoped();
        let budgeted = if scoped_budget {
            ObjType::try_get_sprite_for_render(&client.cache, &mut self.pix3d, id, outline, count)?
        } else {
            None
        };
        let legacy = if scoped_budget {
            None
        } else {
            ObjType::get_sprite(&client.cache, &mut self.pix3d, id, outline, count)
        };
        Ok(InventorySprite { budgeted, legacy })
    }

    fn draw_inventory_sprite(
        &self,
        client: &mut Client,
        child: &IfTypeView<'_>,
        sprite: &Pix32,
        item: &mut InventoryItem,
        surface: &mut Pix2D,
        layer: &mut LayerState<'_>,
    ) {
        let dragging = client.obj_drag_area != 0
            && client.obj_drag_slot == item.slot
            && client.obj_drag_com_id == child.id;
        if dragging {
            item.dx = client.shell.mouse_x - client.obj_grab_x;
            item.dy = client.shell.mouse_y - client.obj_grab_y;
            if item.dx < 5 && item.dx > -5 {
                item.dx = 0;
            }
            if item.dy < 5 && item.dy > -5 {
                item.dy = 0;
            }
            if client.obj_drag_cycles < 5 {
                item.dx = 0;
                item.dy = 0;
            }
            sprite.trans_plot_sprite(surface, item.x + item.dx, item.y + item.dy, 128);
            autoscroll_inventory_drag(client, surface, item, layer);
        } else if client.selected_area != 0
            && client.selected_item == item.slot
            && client.selected_com_id == child.id
        {
            sprite.trans_plot_sprite(surface, item.x, item.y, 128);
        } else {
            sprite.plot_sprite(surface, item.x, item.y);
        }
        if sprite.owi == 33 || item.count != 1 {
            self.draw_inventory_count(client, item.count, item, surface);
        }
    }

    fn draw_inventory_count(
        &self,
        client: &Client,
        count: i32,
        item: &InventoryItem,
        surface: &mut Pix2D,
    ) {
        let text = self.inv_number(client, count);
        if let Some(p11) = self.media.p11.as_ref() {
            p11.draw_string_tag(
                surface,
                &text,
                item.x + item.dx + 1,
                item.y + item.dy + 10,
                0,
                false,
            );
            p11.draw_string_tag(
                surface,
                &text,
                item.x + item.dx,
                item.y + item.dy + 9,
                16776960,
                false,
            );
        }
    }

    fn draw_inventory_background(
        &mut self,
        client: &Client,
        child: &IfTypeView<'_>,
        slot: i32,
        x: i32,
        y: i32,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let Some(names) = &child.inv_background_name else {
            return Ok(());
        };
        let Some(Some(name)) = names.get(slot as usize) else {
            return Ok(());
        };
        let Some((name, index)) = name.rsplit_once(',') else {
            return Ok(());
        };
        let Ok(index) = index.trim().parse::<i32>() else {
            return Ok(());
        };
        if let Some(sprite) = self
            .graphic_sprites
            .get(client.resource_cache_dir(), name, index)?
        {
            sprite.plot_sprite(surface, x, y);
        }
        Ok(())
    }

    pub(super) fn draw_inventory_text_grid(
        &self,
        client: &Client,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        surface: &mut Pix2D,
    ) {
        let Some(link_obj_type) = &child.link_obj_type else {
            return;
        };
        let Some(link_obj_number) = &child.link_obj_number else {
            return;
        };
        let mut slot = 0;
        for row in 0..child.height {
            for col in 0..child.width {
                if link_obj_type.get(slot as usize).copied().unwrap_or(0) > 0 {
                    let text_slot = InventoryTextSlot {
                        id: link_obj_type[slot as usize] - 1,
                        count: link_obj_number[slot as usize],
                        child_x,
                        child_y,
                        row,
                        col,
                    };
                    self.draw_inventory_text_slot(client, child, text_slot, surface);
                }
                slot += 1;
            }
        }
    }

    fn draw_inventory_text_slot(
        &self,
        client: &Client,
        child: &IfTypeView<'_>,
        slot: InventoryTextSlot,
        surface: &mut Pix2D,
    ) {
        if slot.id as usize >= client.cache.objs.len() {
            return;
        }
        let object = &client.cache.objs[slot.id as usize];
        let mut text = object.name.clone();
        if object.stackable || slot.count != 1 {
            text.push_str(&format!(" x{}", self.nice_number(client, slot.count)));
        }
        let text_x = slot.child_x + slot.col * (child.margin_x + 115);
        let text_y = slot.child_y + slot.row * (child.margin_y + 12);
        if let Some(font) = self.interface_font(child.font) {
            draw_inventory_text_line(font, surface, child, text, text_x, text_y);
        }
    }
}

fn autoscroll_inventory_drag(
    client: &mut Client,
    surface: &Pix2D,
    item: &InventoryItem,
    layer: &mut LayerState<'_>,
) {
    let layer_scroll = &mut *layer.scroll;
    let layer_sh = layer.scroll_height;
    let height = layer.viewport_height;
    if item.y + item.dy < surface.clip_min_y && *layer_scroll > 0 {
        let mut autoscroll =
            ((surface.clip_min_y - item.y - item.dy) * client.world_update_num) / 3;
        if autoscroll > client.world_update_num * 10 {
            autoscroll = client.world_update_num * 10;
        }
        if autoscroll > *layer_scroll {
            autoscroll = *layer_scroll;
        }
        *layer_scroll -= autoscroll;
        client.obj_grab_y += autoscroll;
    }
    if item.y + item.dy + 32 > surface.clip_max_y && *layer_scroll < layer_sh - height {
        let mut autoscroll =
            ((item.y + item.dy + 32 - surface.clip_max_y) * client.world_update_num) / 3;
        if autoscroll > client.world_update_num * 10 {
            autoscroll = client.world_update_num * 10;
        }
        if autoscroll > layer_sh - height - *layer_scroll {
            autoscroll = layer_sh - height - *layer_scroll;
        }
        *layer_scroll += autoscroll;
        client.obj_grab_y -= autoscroll;
    }
}

fn draw_inventory_text_line(
    font: &crate::graphics::PixFont,
    surface: &mut Pix2D,
    child: &IfTypeView<'_>,
    text: String,
    text_x: i32,
    text_y: i32,
) {
    if child.centre {
        font.centre_string_tag(
            surface,
            &text,
            text_x + child.width / 2,
            text_y,
            child.colour,
            child.shadow,
        );
    } else {
        font.draw_string_tag(surface, &text, text_x, text_y, child.colour, child.shadow);
    }
}

fn inventory_slot_position(
    child: &IfTypeView<'_>,
    frame: &ChildFrame,
    row: i32,
    col: i32,
    slot: i32,
) -> (i32, i32) {
    let mut x = frame.x + col * (child.margin_x + 32);
    let mut y = frame.y + row * (child.margin_y + 32);
    if slot < 20 {
        if let Some(xs) = &child.inv_background_x {
            x += xs[slot as usize];
        }
        if let Some(ys) = &child.inv_background_y {
            y += ys[slot as usize];
        }
    }
    (x, y)
}

fn inventory_slot_visible(client: &Client, surface: &Pix2D, slot: i32, x: i32, y: i32) -> bool {
    (x > surface.clip_min_x - 32
        && x < surface.clip_max_x
        && y > surface.clip_min_y - 32
        && y < surface.clip_max_y)
        || (client.obj_drag_area != 0 && client.obj_drag_slot == slot)
}

fn inventory_outline(client: &Client, child: &IfTypeView<'_>, slot: i32) -> i32 {
    if client.use_mode == 1
        && client.obj_selected_slot == slot
        && client.obj_selected_com_id == child.id
    {
        16777215
    } else {
        0
    }
}
