use super::super::super::*;
use super::ComponentContext;

struct InventoryCell<'a> {
    child: &'a IfTypeView<'a>,
    child_x: i32,
    child_y: i32,
    row: i32,
    col: i32,
    slot: i32,
    context: ComponentContext,
}

struct InventorySlot<'a> {
    child: &'a IfTypeView<'a>,
    obj_id: i32,
    slot: i32,
    obj_name: String,
    obj_iop: [Option<String>; 5],
}

impl Client {
    pub(super) fn add_inventory_options(
        &mut self,
        child: IfTypeOwned,
        child_x: i32,
        child_y: i32,
        context: &ComponentContext,
    ) {
        let Some(child) = child.view() else { return };
        let mut slot = 0;
        for row in 0..child.height {
            for col in 0..child.width {
                self.add_inventory_cell(InventoryCell {
                    child: &child,
                    child_x,
                    child_y,
                    row,
                    col,
                    slot,
                    context: *context,
                });
                slot += 1;
            }
        }
    }

    fn add_inventory_cell(&mut self, cell: InventoryCell<'_>) {
        let (slot_x, slot_y) = inventory_slot_position(
            cell.child,
            cell.child_x,
            cell.child_y,
            cell.row,
            cell.col,
            cell.slot,
        );
        if !inventory_slot_hit(cell.context, slot_x, slot_y) {
            return;
        }
        self.hovered_slot = cell.slot;
        self.hovered_slot_com_id = cell.child.id;
        // TS 9678: empty slots (no link) stop here.
        let Some(obj_id) = cell
            .child
            .link_obj_type
            .as_deref()
            .and_then(|t| t.get(cell.slot as usize))
            .copied()
            .filter(|&id| id > 0)
        else {
            return;
        };
        let obj_id = obj_id - 1;
        let Some((obj_name, obj_iop)) = self
            .cache
            .objs
            .get(obj_id as usize)
            .map(|o| (o.name.clone(), o.iop.clone()))
        else {
            return;
        };
        self.add_inventory_slot_options(InventorySlot {
            child: cell.child,
            obj_id,
            slot: cell.slot,
            obj_name,
            obj_iop,
        });
    }

    fn add_inventory_slot_options(&mut self, slot: InventorySlot<'_>) {
        if self.use_mode == 1 && slot.child.obj_ops {
            self.add_held_use_option(&slot);
            return;
        }
        if self.target_mode == 1 && slot.child.obj_ops {
            self.add_held_target_option(&slot);
            return;
        }
        self.add_inventory_default_options(&slot);
    }

    fn add_held_use_option(&mut self, slot: &InventorySlot<'_>) {
        // the selected slot itself has no Use option
        // (TS 9686)
        if slot.child.id == self.obj_selected_com_id && slot.slot == self.obj_selected_slot {
            return;
        }
        let option = format!("Use {} with @lre@{}", self.obj_selected_name, slot.obj_name);
        self.push_option(
            option,
            MiniMenuAction::USEHELD_ONHELD,
            slot.obj_id,
            slot.slot,
            slot.child.id,
        );
    }

    fn add_held_target_option(&mut self, slot: &InventorySlot<'_>) {
        if (self.target_mask & 0x10) != 0x10 {
            return;
        }
        let option = format!("{} @lre@{}", self.target_op, slot.obj_name);
        self.push_option(
            option,
            MiniMenuAction::TGT_HELD,
            slot.obj_id,
            slot.slot,
            slot.child.id,
        );
    }

    fn add_inventory_default_options(&mut self, slot: &InventorySlot<'_>) {
        self.add_object_high_options(slot);
        if slot.child.obj_use {
            let option = format!("Use @lre@{}", slot.obj_name);
            self.push_option(
                option,
                MiniMenuAction::USEHELD_START,
                slot.obj_id,
                slot.slot,
                slot.child.id,
            );
        }
        self.add_object_low_options(slot);
        self.add_inventory_component_options(slot);
        let option = format!("Examine @lre@{}", slot.obj_name);
        self.push_option(
            option,
            MiniMenuAction::OP_HELD6,
            slot.obj_id,
            slot.slot,
            slot.child.id,
        );
    }

    // obj iop 4..3 with the Drop fallback at 4
    // (TS 9706-9724)
    fn add_object_high_options(&mut self, slot: &InventorySlot<'_>) {
        if !slot.child.obj_ops {
            return;
        }
        for op in (3..=4).rev() {
            if let Some(text) = &slot.obj_iop[op as usize] {
                let option = format!("{text} @lre@{}", slot.obj_name);
                let action = if op == 3 {
                    MiniMenuAction::OP_HELD4
                } else {
                    MiniMenuAction::OP_HELD5
                };
                self.push_option(option, action, slot.obj_id, slot.slot, slot.child.id);
            } else if op == 4 {
                let option = format!("Drop @lre@{}", slot.obj_name);
                self.push_option(
                    option,
                    MiniMenuAction::OP_HELD5,
                    slot.obj_id,
                    slot.slot,
                    slot.child.id,
                );
            }
        }
    }

    // obj iop 2..0 (TS 9737-9753)
    fn add_object_low_options(&mut self, slot: &InventorySlot<'_>) {
        if !slot.child.obj_ops {
            return;
        }
        for op in (0..=2).rev() {
            if let Some(text) = &slot.obj_iop[op as usize] {
                let option = format!("{text} @lre@{}", slot.obj_name);
                let action = match op {
                    0 => MiniMenuAction::OP_HELD1,
                    1 => MiniMenuAction::OP_HELD2,
                    _ => MiniMenuAction::OP_HELD3,
                };
                self.push_option(option, action, slot.obj_id, slot.slot, slot.child.id);
            }
        }
    }

    // the component's own iop 4..0 (TS 9759-9781)
    fn add_inventory_component_options(&mut self, slot: &InventorySlot<'_>) {
        for op in (0..=4).rev() {
            if let Some(text) = &slot.child.iop[op as usize] {
                let option = format!("{text} @lre@{}", slot.obj_name);
                let action = match op {
                    0 => MiniMenuAction::INV_BUTTON1,
                    1 => MiniMenuAction::INV_BUTTON2,
                    2 => MiniMenuAction::INV_BUTTON3,
                    3 => MiniMenuAction::INV_BUTTON4,
                    _ => MiniMenuAction::INV_BUTTON5,
                };
                self.push_option(option, action, slot.obj_id, slot.slot, slot.child.id);
            }
        }
    }
}

fn inventory_slot_position(
    child: &IfTypeView<'_>,
    child_x: i32,
    child_y: i32,
    row: i32,
    col: i32,
    slot: i32,
) -> (i32, i32) {
    let mut slot_x = child_x + col * (child.margin_x + 32);
    let mut slot_y = child_y + row * (child.margin_y + 32);
    if slot < 20 {
        if let Some(xs) = &child.inv_background_x {
            slot_x += xs[slot as usize];
        }
        if let Some(ys) = &child.inv_background_y {
            slot_y += ys[slot as usize];
        }
    }
    (slot_x, slot_y)
}

fn inventory_slot_hit(context: ComponentContext, slot_x: i32, slot_y: i32) -> bool {
    context.mouse_x >= slot_x
        && context.mouse_y >= slot_y
        && context.mouse_x < slot_x + 32
        && context.mouse_y < slot_y + 32
}
