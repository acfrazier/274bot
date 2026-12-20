use super::super::*;

pub(super) fn apply_basic(client: &mut Client, operation: R289InterfaceOperation) {
    match operation {
        R289InterfaceOperation::IfSetTab { component, tab } => set_tab(client, component, tab),
        R289InterfaceOperation::IfSetHide { component, hide } => {
            if let Some(com) = client.iface_mut(component as usize) {
                com.hide = hide;
            }
        }
        R289InterfaceOperation::IfSetPosition { component, x, y } => {
            if let Some(com) = client.iface_mut(component as usize) {
                com.x = x;
                com.y = y;
            }
        }
        R289InterfaceOperation::IfSetModel { .. }
        | R289InterfaceOperation::IfSetNpcHead { .. }
        | R289InterfaceOperation::IfSetAnim { .. }
        | R289InterfaceOperation::IfSetColour { .. } => apply_model(client, operation),
        _ => {}
    }
}

fn apply_model(client: &mut Client, operation: R289InterfaceOperation) {
    match operation {
        R289InterfaceOperation::IfSetModel { component, model } => {
            if let Some(com) = client.iface_mut(component as usize) {
                com.model1_type = 1;
                com.model1_id = model;
            }
        }
        R289InterfaceOperation::IfSetNpcHead { component, npc } => {
            if let Some(com) = client.iface_mut(component as usize) {
                com.model1_type = 2;
                com.model1_id = npc;
            }
        }
        R289InterfaceOperation::IfSetAnim {
            component,
            sequence,
        } => set_anim(client, component, sequence),
        R289InterfaceOperation::IfSetColour { component, colour } => {
            set_colour(client, component, colour);
        }
        _ => {}
    }
}

pub(super) fn apply_content(client: &mut Client, operation: R289InterfaceOperation) {
    match operation {
        R289InterfaceOperation::IfSetText { component, text } => set_text(client, component, text),
        R289InterfaceOperation::IfSetScrollPos {
            component,
            position,
        } => set_scroll_pos(client, component, position),
        R289InterfaceOperation::IfSetObject {
            component,
            object,
            divisor,
        } => set_object(client, component, object, divisor),
        R289InterfaceOperation::IfSetPlayerHead(component) => set_player_head(client, component),
        _ => {}
    }
}

fn set_tab(client: &mut Client, component: i32, tab: i32) {
    if (0..14).contains(&tab) {
        client.side_icon[tab as usize] = component;
    }
    client.redraw_side = true;
    client.redraw_icons = true;
}

fn set_anim(client: &mut Client, component: i32, sequence: i32) {
    if let Some(com) = client.iface_mut(component as usize) {
        com.model_anim = sequence;
        if sequence == -1 {
            com.anim_frame = 0;
            com.anim_cycle = 0;
        }
    }
}

fn set_colour(client: &mut Client, component: i32, colour: i32) {
    if let Some(com) = client.iface_mut(component as usize) {
        com.colour = ((colour >> 10) & 31) << 19 | ((colour >> 5) & 31) << 11 | (colour & 31) << 3;
    }
}

fn set_text(client: &mut Client, component: i32, text: String) {
    let active = client.if_(component as usize).is_some_and(|component| {
        (0..14).contains(&client.active_icon)
            && component.layer_id == client.side_icon[client.active_icon as usize]
    });
    if let Some(com) = client.iface_mut(component as usize) {
        com.text = text;
    }
    if active {
        client.redraw_side = true;
    }
}

fn set_scroll_pos(client: &mut Client, component: i32, mut position: i32) {
    let layer = client
        .if_(component as usize)
        .map(|component| (component.r#type, component.height));
    if let Some((kind, height)) = layer {
        if kind == ComponentType::TYPE_LAYER {
            let max = client
                .if_(component as usize)
                .map(|component| component.scroll_height)
                .unwrap_or(0)
                - height;
            position = position.max(0).min(max);
            if let Some(com) = client.iface_mut(component as usize) {
                com.scroll_pos = position;
            }
        }
    }
}

fn set_object(client: &mut Client, component: i32, object: i32, divisor: i32) {
    let (xan, yan, zoom) = client
        .cache
        .objs
        .get(object as usize)
        .map(|object| (object.xan2d, object.yan2d, object.zoom2d))
        .unwrap_or((0, 0, 0));
    if let Some(com) = client.iface_mut(component as usize) {
        if object == 65535 {
            com.model1_type = 0;
        } else {
            com.model1_type = 4;
            com.model1_id = object;
            com.model_xan = xan;
            com.model_yan = yan;
            com.model_zoom = if divisor == 0 {
                0
            } else {
                zoom * 100 / divisor
            };
        }
    }
}

fn set_player_head(client: &mut Client, component: i32) {
    let head = client.local_player.as_ref().map(player_head);
    if let (Some(com), Some(head)) = (client.iface_mut(component as usize), head) {
        com.model1_type = 3;
        com.model1_id = head;
    }
}

fn player_head(local: &ClientPlayer) -> i32 {
    local.transmog.map_or_else(
        || {
            (i32::from(local.colour[0]) << 24)
                .wrapping_add(i32::from(local.colour[4]) << 18)
                .wrapping_add(i32::from(local.appearance[0]) << 12)
                .wrapping_add(i32::from(local.appearance[8]) << 6)
                .wrapping_add(i32::from(local.appearance[11]))
        },
        |npc_id| (npc_id as i32).wrapping_add(305419896),
    )
}
