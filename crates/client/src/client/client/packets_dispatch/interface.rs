// Focused Client implementation slice.
use super::super::*;

impl Client {
    pub(super) fn dispatch_274_interface_a(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::REBUILD_NORMAL => {
                self.apply_rebuild_normal(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETICON => {
                self.apply_if_seticon(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SHOWICON => {
                self.apply_if_showicon(payload.g1());
                self.ptype = -1;
            }
            ServerProt::IF_OPENSIDE => {
                self.apply_if_openside(payload);
                self.ptype = -1;
            }
            ServerProt::IF_CLOSE => {
                self.apply_if_close();
                self.ptype = -1;
            }
            ServerProt::IF_OPENCHAT => {
                self.apply_if_openchat(payload);
                self.ptype = -1;
            }
            ServerProt::IF_OPENMAIN_SIDE => {
                self.apply_if_openmain_side(payload);
                self.ptype = -1;
            }
            ServerProt::IF_OPENMAIN => {
                self.apply_if_openmain(payload);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn dispatch_274_interface_b(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::IF_OPENOVERLAY => {
                self.apply_if_openoverlay(payload);
                self.ptype = -1;
            }
            ServerProt::TUT_FLASH => {
                self.apply_tut_flash(payload.g1());
                self.ptype = -1;
            }
            ServerProt::TUT_OPEN => {
                self.apply_tut_open(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETCOLOUR => {
                self.set_interface_colour(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETHIDE => {
                self.packet_if_hide(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETOBJECT => {
                self.packet_if_object(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETMODEL => {
                self.packet_if_model(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETANIM => {
                self.packet_if_anim(payload);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn dispatch_274_interface_c(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::IF_SETPLAYERHEAD => {
                self.packet_if_player_head(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETTEXT => {
                self.packet_if_text(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETNPCHEAD => {
                self.packet_if_npc_head(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETPOSITION => {
                self.packet_if_position(payload);
                self.ptype = -1;
            }
            ServerProt::IF_SETSCROLLPOS => {
                self.packet_if_scroll_pos(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_INV_STOP_TRANSMIT => {
                self.packet_inventory_stop(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_INV_FULL => {
                self.apply_update_inv_full(payload, /*count_is_g2=*/ false);
                self.ptype = -1;
            }
            ServerProt::UPDATE_INV_PARTIAL => {
                self.apply_update_inv_partial(payload, /*slot_is_gsmart=*/ false);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    fn packet_if_hide(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let hide = payload.g1() == 1;
        if let Some(com) = self
            .ifaces_mut
            .get_mut_if(com_id as usize, |com| com.hide != hide)
        {
            com.hide = hide;
        }
    }

    fn packet_if_object(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let obj_id = payload.g2();
        let zoom = payload.g2();
        let (xan2d, yan2d, zoom2d) = if (obj_id as usize) < self.cache.objs.len() {
            let r#type = self.cache.obj(obj_id as usize);
            (r#type.xan2d, r#type.yan2d, r#type.zoom2d)
        } else {
            (0, 0, 0)
        };
        // JS `(x * 100) / zoom | 0` with zoom 0 is Infinity | 0 = 0
        let model_zoom = if zoom == 0 { 0 } else { (zoom2d * 100) / zoom };
        let model = (4, obj_id, xan2d, yan2d, model_zoom);
        if let Some(com) = self.ifaces_mut.get_mut_if(com_id as usize, |com| {
            (
                com.model1_type,
                com.model1_id,
                com.model_xan,
                com.model_yan,
                com.model_zoom,
            ) != model
        }) {
            com.model1_type = 4;
            com.model1_id = obj_id;
            com.model_xan = xan2d;
            com.model_yan = yan2d;
            com.model_zoom = model_zoom;
        }
    }

    fn packet_if_model(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let model_id = payload.g2();
        self.set_iface_model(com_id, 1, model_id);
    }

    fn packet_if_anim(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let seq_id = payload.g2b();
        self.set_iface_anim(com_id, seq_id);
    }

    fn packet_if_player_head(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let head = self.local_player.as_ref().map(|local| {
            (local.appearance[8] as i32) << 6
                | (local.appearance[0] as i32) << 12
                | (local.colour[0] as i32) << 24
                | (local.colour[4] as i32) << 18
                | local.appearance[11] as i32
        });
        if let Some(model1_id) = head {
            self.set_iface_model(com_id, 3, model1_id);
        }
    }

    fn packet_if_text(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let text = payload.gjstr();
        // Decode read (`layer_id`) before the overlay borrow.
        let on_active_tab = self
            .if_(com_id as usize)
            .is_some_and(|com| com.layer_id == self.side_icon[self.active_icon as usize]);
        // TS 6164: redraw the side when the edited text sits on
        // the active tab's interface.
        if self.set_iface_text(com_id, text) && on_active_tab {
            self.redraw_side = true;
        }
    }

    fn packet_if_npc_head(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let npc_id = payload.g2();
        self.set_iface_model(com_id, 2, npc_id);
    }

    fn packet_if_position(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let x = payload.g2b();
        let y = payload.g2b();
        if let Some(com) = self
            .ifaces_mut
            .get_mut_if(com_id as usize, |com| (com.x, com.y) != (x, y))
        {
            com.x = x;
            com.y = y;
        }
    }

    fn packet_if_scroll_pos(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let mut pos = payload.g2();
        // Decode reads (type, height) before the overlay borrow.
        let layer = self
            .if_(com_id as usize)
            .map(|com| (com.r#type, com.height))
            .unwrap_or((-1, 0));
        if layer.0 != ComponentType::TYPE_LAYER {
            return;
        }
        let Some(scroll_height) = self
            .ifaces_mut
            .get(com_id as usize)
            .map(|com| com.scroll_height)
        else {
            return;
        };
        if pos < 0 {
            pos = 0;
        }
        if pos > scroll_height - layer.1 {
            pos = scroll_height - layer.1;
        }
        if let Some(com) = self
            .ifaces_mut
            .get_mut_if(com_id as usize, |com| com.scroll_pos != pos)
        {
            com.scroll_pos = pos;
        }
    }

    fn packet_inventory_stop(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        if let Some(inv) = self
            .ifaces_mut
            .get_mut_if(com_id as usize, |inv| !inv.inv_cleared())
        {
            if let Some(link_types) = inv.link_obj_type.as_mut() {
                // [sic] TS writes -1 then 0; the final value is 0
                for t in link_types.iter_mut() {
                    *t = 0;
                }
            }
        }
        self.observe_inventory_stop(com_id);
    }

    pub(crate) fn set_iface_model(&mut self, com_id: i32, model1_type: i32, model1_id: i32) {
        if let Some(com) = self.ifaces_mut.get_mut_if(com_id as usize, |com| {
            (com.model1_type, com.model1_id) != (model1_type, model1_id)
        }) {
            com.model1_type = model1_type;
            com.model1_id = model1_id;
        }
    }

    pub(crate) fn set_iface_anim(&mut self, com_id: i32, seq_id: i32) {
        let reset = seq_id == -1;
        if let Some(com) = self.ifaces_mut.get_mut_if(com_id as usize, |com| {
            com.model_anim != seq_id || (reset && (com.anim_frame, com.anim_cycle) != (0, 0))
        }) {
            com.model_anim = seq_id;
            if reset {
                com.anim_frame = 0;
                com.anim_cycle = 0;
            }
        }
    }

    pub(crate) fn set_iface_text(&mut self, com_id: i32, text: String) -> bool {
        let Some(current) = self.ifaces_mut.get(com_id as usize) else {
            return false;
        };
        if current.text != text {
            if let Some(com) = self.ifaces_mut.get_mut(com_id as usize) {
                com.text = text;
            }
        }
        true
    }
}
