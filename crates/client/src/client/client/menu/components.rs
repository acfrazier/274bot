use super::super::*;

mod buttons;
mod inventory;
mod layer;

#[derive(Clone, Copy)]
pub(super) struct ComponentContext {
    pub mouse_x: i32,
    pub mouse_y: i32,
}

impl Client {
    pub(crate) fn add_component_options(
        &mut self,
        com_id: i32,
        mouse_x: i32,
        mouse_y: i32,
        x: i32,
        y: i32,
        scroll: i32,
    ) {
        let Some(com) = self.if_(com_id as usize) else {
            return;
        };
        let (width, height) = self.interface_layer_size(com_id, com.width, com.height);
        if com.r#type != ComponentType::TYPE_LAYER
            || com.hide
            || mouse_x < x
            || mouse_y < y
            || mouse_x > x + width
            || mouse_y > y + height
        {
            return;
        }
        let ifaces = Arc::clone(&self.ifaces);
        let Some(base_com) = ifaces.get(com_id as usize).and_then(|o| o.as_deref()) else {
            return;
        };
        let (Some(children), Some(child_x), Some(child_y)) = (
            base_com.children.as_deref(),
            base_com.child_x.as_deref(),
            base_com.child_y.as_deref(),
        ) else {
            return;
        };
        let context = ComponentContext { mouse_x, mouse_y };
        for i in 0..children.len() {
            let child_id = children[i];
            let Some(handle) = IfTypeOwned::new(&ifaces, &self.ifaces_mut, child_id as usize)
            else {
                continue;
            };
            let Some(child) = handle.view() else { continue };
            let child_x = child_x[i] + x + child.x;
            let child_y = child_y[i] + y - scroll + child.y;
            self.update_component_hover(&child, child_x, child_y, &context);
            match child.r#type {
                ComponentType::TYPE_LAYER => {
                    self.add_layer_options(child_id, child.scroll_pos, child_x, child_y, &context);
                }
                ComponentType::TYPE_INV => {
                    self.add_inventory_options(handle, child_x, child_y, &context);
                }
                _ => {
                    self.add_button_options(&child, child_x, child_y, &context);
                }
            }
        }
    }

    fn update_component_hover(
        &mut self,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        context: &ComponentContext,
    ) {
        if (child.over_layer_id >= 0 || child.colour_over != 0)
            && context.mouse_x >= child_x
            && context.mouse_y >= child_y
            && context.mouse_x < child_x + child.width
            && context.mouse_y < child_y + child.height
        {
            self.last_over_com_id = if child.over_layer_id >= 0 {
                child.over_layer_id
            } else {
                child.id
            };
        }
    }
}
