//! Interface operation handlers for revision 377: modal layer management,
//! component model/colour/text setters, dialogs, tabs, and scroll positions.
use super::*;
use crate::client::packet_377::interface_packet_377::InterfaceOperation377 as I;

impl Client {
    /// Apply an interface operation. Returns `true` when the interface
    /// generation should be published.
    pub(super) fn apply_interface_377(&mut self, operation: &I<'_>) -> bool {
        if self.apply_interface_model_377(operation) {
            return true;
        }
        if self.apply_interface_modal_377(operation) {
            return true;
        }
        true
    }

    /// Handle component model/colour/text/animation setters.
    /// Returns `true` when the operation was handled.
    fn apply_interface_model_377(&mut self, operation: &I<'_>) -> bool {
        if self.apply_interface_model_basic_377(operation) {
            return true;
        }
        self.apply_interface_model_advanced_377(operation)
    }

    /// Handle basic component setters: position, model, npc head, colour,
    /// rotation, hide.
    fn apply_interface_model_basic_377(&mut self, operation: &I<'_>) -> bool {
        match operation {
            I::SetPosition { component, x, y } => self.if_set_position_377(*component, *x, *y),
            I::SetModel { component, model } => self.if_set_model_377(*component, 1, *model),
            I::SetNpcHead { component, npc } => self.if_set_model_377(*component, 2, *npc),
            I::SetColour { component, rgb555 } => self.if_set_colour_377(*component, *rgb555),
            I::SetRotation { component, packed } => self.if_set_rotation_377(*component, *packed),
            I::SetHide { component, hidden } => self.if_set_hide_377(*component, *hidden),
            _ => return false,
        }
        true
    }

    /// Set a component's x/y offset.
    fn if_set_position_377(&mut self, component: i32, x: i32, y: i32) {
        if let Some(com) = self
            .ifaces_mut
            .ensure_mut_if(component as usize, |com| (com.x, com.y) != (x, y))
        {
            com.x = x;
            com.y = y;
        }
    }

    /// Set a component's colour from a packed RGB555 value.
    fn if_set_colour_377(&mut self, component: i32, rgb555: i32) {
        let colour =
            ((rgb555 & 31) << 3) + (((rgb555 >> 10) & 31) << 19) + (((rgb555 >> 5) & 31) << 11);
        if let Some(com) = self
            .ifaces_mut
            .ensure_mut_if(component as usize, |com| com.colour != colour)
        {
            com.colour = colour;
        }
    }

    /// Set a component's packed model rotation speeds.
    fn if_set_rotation_377(&mut self, component: i32, packed: i32) {
        if let Some(com) = self
            .ifaces_mut
            .ensure_mut_if(component as usize, |com| com.model_rotation != packed)
        {
            com.model_rotation = packed;
        }
    }

    /// Set a component's hidden flag.
    fn if_set_hide_377(&mut self, component: i32, hidden: bool) {
        if let Some(com) = self
            .ifaces_mut
            .ensure_mut_if(component as usize, |com| com.hide != hidden)
        {
            com.hide = hidden;
        }
    }

    /// Handle advanced component setters: player head, object, angle, anim,
    /// text, scroll position.
    fn apply_interface_model_advanced_377(&mut self, operation: &I<'_>) -> bool {
        match operation {
            I::SetPlayerHead { component } => self.if_set_player_head(*component),
            I::SetObject {
                component,
                object,
                divisor,
            } => self.if_set_object(*component, *object, *divisor),
            I::SetAngle {
                component,
                xan,
                yan,
                zoom,
            } => self.if_set_angle(*component, *xan, *yan, *zoom),
            I::SetAnim {
                component,
                sequence,
            } => self.if_set_anim(*component, *sequence),
            I::SetText { component, text } => self.if_set_text(*component, text),
            I::SetScrollPos {
                component,
                position,
            } => self.if_set_scroll_pos(*component, *position),
            _ => return false,
        }
        true
    }

    /// Handle modal layer management: open/close chat, main, side, overlay,
    /// fullscreen, tabs, and dialogs.
    /// Returns `true` when the operation was handled.
    fn apply_interface_modal_377(&mut self, operation: &I<'_>) -> bool {
        if self.apply_interface_modal_open_377(operation) {
            return true;
        }
        self.apply_interface_modal_misc_377(operation)
    }

    /// Handle modal open operations: chat, main, main+side, side, fullscreen.
    fn apply_interface_modal_open_377(&mut self, operation: &I<'_>) -> bool {
        match operation {
            I::OpenChat { component } => self.if_open_chat(*component),
            I::OpenMain { component } => self.if_open_main(*component),
            I::OpenMainSide { main, side } => self.if_open_main_side(*main, *side),
            I::OpenSide { component } => self.if_open_side(*component),
            I::OpenFull { overlay, main } => self.if_open_full(*overlay, *main),
            _ => return false,
        }
        true
    }

    /// Handle modal misc operations: overlay, tutorial, close, tabs, dialogs.
    fn apply_interface_modal_misc_377(&mut self, operation: &I<'_>) -> bool {
        match operation {
            I::OpenOverlay { component } => self.if_open_overlay(*component),
            I::TutOpen { component } => self.if_tut_open(*component),
            I::Close => self.if_close(),
            I::SetTab { tab, component } => self.if_set_tab(*tab, *component),
            I::SetTabActive { tab } => self.if_set_tab_active(*tab),
            I::TutFlash { tab } => self.apply_tut_flash(*tab),
            I::NameDialog => self.open_name_dialog_377(),
            I::CountDialog => self.open_count_dialog_377(),
            _ => return false,
        }
        true
    }

    /// Set a component's model type and id.
    fn if_set_model_377(&mut self, component: i32, model1_type: i32, model1_id: i32) {
        if let Some(com) = self.ifaces_mut.ensure_mut_if(component as usize, |com| {
            (com.model1_type, com.model1_id) != (model1_type, model1_id)
        }) {
            com.model1_type = model1_type;
            com.model1_id = model1_id;
        }
    }

    /// Set a component's model angles and zoom.
    fn if_set_angle(&mut self, component: i32, xan: i32, yan: i32, zoom: i32) {
        if let Some(com) = self.ifaces_mut.ensure_mut_if(component as usize, |com| {
            (com.model_xan, com.model_yan, com.model_zoom) != (xan, yan, zoom)
        }) {
            com.model_xan = xan;
            com.model_yan = yan;
            com.model_zoom = zoom;
        }
    }

    /// Set a component's animation, resetting frame/cycle when changed or
    /// when the sequence is -1.
    fn if_set_anim(&mut self, component: i32, sequence: i32) {
        if let Some(com) = self.ifaces_mut.ensure_mut_if(component as usize, |com| {
            com.model_anim != sequence
                || (sequence == -1 && (com.anim_frame, com.anim_cycle) != (0, 0))
        }) {
            com.model_anim = sequence;
            com.anim_frame = 0;
            com.anim_cycle = 0;
        }
    }

    /// Java: Close — unload side/chat/main/fullscreen layers and apply IF_CLOSE.
    fn if_close(&mut self) {
        self.unload_interface_377(self.side_modal_id);
        self.unload_interface_377(self.chat_modal_id);
        self.unload_interface_377(self.main_modal_id);
        self.clear_fullscreen_interfaces_377();
        self.apply_if_close();
    }

    /// Open a tutorial chat component, unloading the previous one if different.
    fn if_tut_open(&mut self, component: i32) {
        if self.tut_com_id != component {
            self.unload_interface_377(self.tut_com_id);
        }
        self.tut_com_id = component;
        self.redraw_chat = true;
    }

    /// Set the active side tab.
    fn if_set_tab_active(&mut self, tab: i32) {
        self.active_icon = tab;
        self.redraw_side = true;
        self.redraw_icons = true;
    }

    /// Java Client.java: OpenChat — reset animations, close fullscreen and
    /// main modal, unload replaced side/chat layers, set the new chat layer.
    fn if_open_chat(&mut self, component: i32) {
        self.if_anim_reset(component);
        self.clear_fullscreen_interfaces_377();
        self.observe_main_modal_close();
        if self.side_modal_id != -1 {
            self.unload_interface_377(self.side_modal_id);
            self.side_modal_id = -1;
            self.redraw_side = true;
            self.redraw_icons = true;
        }
        self.unload_interface_377(self.main_modal_id);
        if self.chat_modal_id != component {
            self.unload_interface_377(self.chat_modal_id);
        }
        self.chat_modal_id = component;
        self.main_modal_id = -1;
        self.redraw_chat = true;
        self.resumed_pause_button = false;
    }

    /// Java Client.java:7905-7915 uses Java int arithmetic for the
    /// appearance-based component model-cache key.
    fn if_set_player_head(&mut self, component: i32) {
        let player = self
            .local_player
            .as_ref()
            .expect("preflight checked the local player");
        let head = if let Some(npc) = player.transmog {
            (npc as i32).wrapping_add(305419896)
        } else {
            (i32::from(player.appearance[11]) << 5)
                .wrapping_add(i32::from(player.appearance[8]) << 10)
                .wrapping_add(i32::from(player.appearance[0]) << 15)
                .wrapping_add(i32::from(player.colour[0]) << 25)
                .wrapping_add(i32::from(player.colour[4]) << 20)
                .wrapping_add(i32::from(player.appearance[1]))
        };
        self.if_set_model_377(component, 3, head);
    }

    /// Set a component's object model: clear on sentinel 65535, otherwise
    /// copy the object's 2D angles and zoom.
    fn if_set_object(&mut self, component: i32, object: i32, divisor: i32) {
        if object == 65535 {
            if let Some(com) = self
                .ifaces_mut
                .ensure_mut_if(component as usize, |com| com.model1_type != 0)
            {
                com.model1_type = 0;
            }
        } else {
            let obj = &self.cache.objs[object as usize];
            let (xan, yan, zoom) = (obj.xan2d, obj.yan2d, obj.zoom2d.wrapping_mul(100) / divisor);
            self.if_set_model_377(component, 4, object);
            self.if_set_angle(component, xan, yan, zoom);
        }
    }

    /// Set a side tab: unload the previous component if different, then set.
    fn if_set_tab(&mut self, tab: i32, component: i32) {
        if self.side_icon[tab as usize] != component {
            self.unload_interface_377(self.side_icon[tab as usize]);
        }
        self.side_icon[tab as usize] = component;
        self.redraw_side = true;
        self.redraw_icons = true;
    }

    /// Open an overlay component, resetting animations and unloading the
    /// previous overlay when different.
    fn if_open_overlay(&mut self, component: i32) {
        if component != -1 {
            self.if_anim_reset(component);
        }
        if self.main_overlay_id != component {
            self.unload_interface_377(self.main_overlay_id);
        }
        self.main_overlay_id = component;
    }

    /// Java Client.java: OpenMain — reset animations, close fullscreen,
    /// unload side/chat/main layers, clear dialog state, set redraw flags.
    fn if_open_main(&mut self, component: i32) {
        self.if_anim_reset(component);
        self.clear_fullscreen_interfaces_377();
        self.observe_main_modal_open();
        self.unload_interface_377(self.side_modal_id);
        self.unload_interface_377(self.chat_modal_id);
        if self.main_modal_id != component {
            self.unload_interface_377(self.main_modal_id);
        }
        self.main_modal_id = component;
        self.side_modal_id = -1;
        self.chat_modal_id = -1;
        self.clear_name_dialog_mode_377();
        self.dialog_input_open = false;
        self.redraw_chat = true;
        self.redraw_side = true;
        self.redraw_icons = true;
        self.resumed_pause_button = false;
    }

    /// Java Client.java:7741-7775 keeps unchanged layers when opening
    /// main+side together.
    fn if_open_main_side(&mut self, main: i32, side: i32) {
        self.observe_main_modal_open();
        self.clear_fullscreen_interfaces_377();
        self.unload_interface_377(self.chat_modal_id);
        if self.chat_modal_id != -1 || self.dialog_input_open {
            self.redraw_chat = true;
        }
        self.chat_modal_id = -1;
        if self.main_modal_id != main {
            self.unload_interface_377(self.main_modal_id);
        }
        if self.side_modal_id != side {
            self.unload_interface_377(self.side_modal_id);
        }
        self.main_modal_id = main;
        self.side_modal_id = side;
        self.clear_name_dialog_mode_377();
        self.dialog_input_open = false;
        self.redraw_side = true;
        self.redraw_icons = true;
        self.resumed_pause_button = false;
    }

    /// Java: preserve the clamp order, including short layers.
    fn if_set_scroll_pos(&mut self, component: i32, position: i32) {
        let view = self.if_(component as usize).expect("validated component");
        if view.r#type == ComponentType::TYPE_LAYER {
            let position = position.max(0).min(view.scroll_height - view.height);
            if let Some(com) = self
                .ifaces_mut
                .ensure_mut_if(component as usize, |com| com.scroll_pos != position)
            {
                com.scroll_pos = position;
            }
        }
    }

    /// Java 8540-8549 mutates the visible component. Rust caches chat pixels
    /// across packet-pump boundaries, so a later text packet must invalidate
    /// its visible layer.
    fn if_set_text(&mut self, component: i32, text: &[u8]) {
        let layer = self
            .if_(component as usize)
            .expect("validated component")
            .layer_id;
        let text = super::appearance::text_377(text);
        if let Some(com) = self
            .ifaces_mut
            .ensure_mut_if(component as usize, |com| com.text != text)
        {
            com.text = text;
        }
        if layer == self.side_icon[self.active_icon as usize] {
            self.redraw_side = true;
        }
        if layer == self.chat_modal_id || layer == self.tut_com_id {
            self.redraw_chat = true;
        }
    }

    /// Java Client.java:8010-8044: open a side modal, closing chat and main.
    fn if_open_side(&mut self, component: i32) {
        self.if_anim_reset(component);
        self.observe_main_modal_close();
        self.unload_interface_377(self.chat_modal_id);
        if self.chat_modal_id != -1 || self.dialog_input_open || self.name_dialog_open_377() {
            self.redraw_chat = true;
        }
        self.chat_modal_id = -1;
        self.clear_fullscreen_interfaces_377();
        self.unload_interface_377(self.main_modal_id);
        self.main_modal_id = -1;
        if self.side_modal_id != component {
            self.unload_interface_377(self.side_modal_id);
        }
        self.side_modal_id = component;
        self.clear_name_dialog_mode_377();
        self.dialog_input_open = false;
        self.redraw_side = true;
        self.redraw_icons = true;
        self.resumed_pause_button = false;
    }

    /// Java Client.java:8467-8498, var177=overlay, var178=main.
    fn if_open_full(&mut self, overlay: i32, main: i32) {
        self.if_anim_reset(main);
        if overlay != -1 {
            self.if_anim_reset(overlay);
        }
        self.observe_main_modal_close();
        self.unload_interface_377(self.main_modal_id);
        self.main_modal_id = -1;
        self.unload_interface_377(self.side_modal_id);
        self.side_modal_id = -1;
        self.unload_interface_377(self.chat_modal_id);
        self.chat_modal_id = -1;
        if self.fullscreen_interface_id_0 != main {
            self.unload_interface_377(self.fullscreen_interface_id_0);
            self.fullscreen_interface_id_0 = main;
        }
        // Preserve Java's comparison against main, not overlay.
        if self.fullscreen_interface_id_1 != main {
            self.unload_interface_377(self.fullscreen_interface_id_1);
            self.fullscreen_interface_id_1 = overlay;
        }
        self.welcome_interface_id = if self
            .ifaces
            .iter()
            .flatten()
            .any(|com| com.layer_id == main && com.client_code == 660)
        {
            main
        } else {
            -1
        };
        self.clear_name_dialog_mode_377();
        self.dialog_input_open = false;
        self.resumed_pause_button = false;
    }
}
