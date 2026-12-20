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
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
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
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.model1_type = 4;
            com.model1_id = obj_id;
            com.model_xan = xan2d;
            com.model_yan = yan2d;
            // JS `(x * 100) / zoom | 0` with zoom 0 is Infinity | 0 = 0
            com.model_zoom = if zoom == 0 { 0 } else { (zoom2d * 100) / zoom };
        }
    }

    fn packet_if_model(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let model_id = payload.g2();
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.model1_type = 1;
            com.model1_id = model_id;
        }
    }

    fn packet_if_anim(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let seq_id = payload.g2b();
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.model_anim = seq_id;
            if seq_id == -1 {
                com.anim_frame = 0;
                com.anim_cycle = 0;
            }
        }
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
        if let (Some(com), Some(model1_id)) = (
            Arc::make_mut(&mut self.ifaces_mut)
                .get_mut(com_id as usize)
                .and_then(|o| o.as_mut())
                .map(Arc::make_mut),
            head,
        ) {
            com.model1_type = 3;
            com.model1_id = model1_id;
        }
    }

    fn packet_if_text(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let text = payload.gjstr();
        // Decode read (`layer_id`) before the overlay borrow.
        let on_active_tab = self
            .if_(com_id as usize)
            .is_some_and(|com| com.layer_id == self.side_icon[self.active_icon as usize]);
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.text = text;
            // TS 6164: redraw the side when the edited text sits on
            // the active tab's interface.
            if on_active_tab {
                self.redraw_side = true;
            }
        }
    }

    fn packet_if_npc_head(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let npc_id = payload.g2();
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.model1_type = 2;
            com.model1_id = npc_id;
        }
    }

    fn packet_if_position(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let x = payload.g2b();
        let y = payload.g2b();
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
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
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            if layer.0 == ComponentType::TYPE_LAYER {
                if pos < 0 {
                    pos = 0;
                }
                if pos > com.scroll_height - layer.1 {
                    pos = com.scroll_height - layer.1;
                }
                com.scroll_pos = pos;
            }
        }
    }

    fn packet_inventory_stop(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        if let Some(inv) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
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
}
