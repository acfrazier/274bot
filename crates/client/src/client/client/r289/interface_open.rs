use super::super::*;

pub(super) fn apply(client: &mut Client, operation: R289InterfaceOperation) {
    match operation {
        R289InterfaceOperation::TutOpen(id) => {
            client.tut_com_id = id;
            client.redraw_chat = true;
        }
        R289InterfaceOperation::IfClose => client.apply_if_close(),
        R289InterfaceOperation::TutFlash(icon) => client.apply_tut_flash(icon),
        R289InterfaceOperation::CountDialog => client.apply_p_countdialog(),
        R289InterfaceOperation::IfSetTabActive(icon) => client.apply_if_showicon(icon),
        R289InterfaceOperation::IfOpenChat(_)
        | R289InterfaceOperation::IfOpenMain(_)
        | R289InterfaceOperation::IfOpenMainSide { .. }
        | R289InterfaceOperation::IfOpenSide(_)
        | R289InterfaceOperation::IfOpenOverlay(_) => apply_modal(client, operation),
        _ => {}
    }
}

fn apply_modal(client: &mut Client, operation: R289InterfaceOperation) {
    match operation {
        R289InterfaceOperation::IfOpenChat(id) => open_chat(client, id),
        R289InterfaceOperation::IfOpenMain(id) => open_main(client, id),
        R289InterfaceOperation::IfOpenMainSide { main, side } => open_main_side(client, main, side),
        R289InterfaceOperation::IfOpenSide(id) => open_side(client, id),
        R289InterfaceOperation::IfOpenOverlay(id) => open_overlay(client, id),
        _ => {}
    }
}

fn open_chat(client: &mut Client, id: i32) {
    client.if_anim_reset(id);
    client.observe_main_modal_close();
    if client.side_modal_id != -1 {
        client.redraw_side = true;
        client.redraw_icons = true;
    }
    client.chat_modal_id = id;
    client.side_modal_id = -1;
    client.main_modal_id = -1;
    client.redraw_chat = true;
    client.resumed_pause_button = false;
}

fn open_main(client: &mut Client, id: i32) {
    client.if_anim_reset(id);
    client.observe_main_modal_open();
    if client.side_modal_id != -1 {
        client.redraw_side = true;
        client.redraw_icons = true;
    }
    if client.chat_modal_id != -1 || client.dialog_input_open {
        client.redraw_chat = true;
    }
    client.main_modal_id = id;
    client.side_modal_id = -1;
    client.chat_modal_id = -1;
    client.dialog_input_open = false;
    client.resumed_pause_button = false;
}

fn open_main_side(client: &mut Client, main: i32, side: i32) {
    client.observe_main_modal_open();
    if client.chat_modal_id != -1 || client.dialog_input_open {
        client.redraw_chat = true;
    }
    client.main_modal_id = main;
    client.side_modal_id = side;
    client.chat_modal_id = -1;
    client.dialog_input_open = false;
    client.redraw_side = true;
    client.redraw_icons = true;
    client.resumed_pause_button = false;
}

fn open_side(client: &mut Client, id: i32) {
    client.if_anim_reset(id);
    client.observe_main_modal_close();
    if client.chat_modal_id != -1 || client.dialog_input_open {
        client.redraw_chat = true;
    }
    client.side_modal_id = id;
    client.main_modal_id = -1;
    client.chat_modal_id = -1;
    client.dialog_input_open = false;
    client.redraw_side = true;
    client.redraw_icons = true;
    client.resumed_pause_button = false;
}

fn open_overlay(client: &mut Client, id: i32) {
    if id >= 0 {
        client.if_anim_reset(id);
    }
    client.main_overlay_id = id;
}
