// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn dispatch_packet_289(&mut self, ptype: i32, payload: &mut Packet) -> R289Outcome {
        let end = self.r289_frame_end(ptype, payload);
        payload.set_frame_end(end);
        assert_eq!(payload.pos, 0, "frame must start at zero");
        self.validate_r289_frame_size(ptype, end);
        if let Some(operation) = R289Operation::decode(self, ptype, payload) {
            return self.apply_operation_289(operation);
        }
        let publication = if let Some(publication) =
            self.dispatch_r289_social_fallback(ptype, payload)
        {
            publication
        } else if let Some(publication) = self.dispatch_r289_interface_fallback(ptype, payload) {
            publication
        } else {
            eprintln!(
                "T1 - {ptype},{} - {},{}",
                self.psize, self.ptype1, self.ptype2
            );
            self.protocol_logout("T1");
            R289Publication::default()
        };
        if self
            .revision_state
            .r289()
            .is_some_and(|state| state.packet_reset)
        {
            R289Outcome::Reset
        } else {
            R289Outcome::Applied(publication)
        }
    }

    fn r289_frame_end(&self, ptype: i32, payload: &Packet) -> usize {
        // A declared zero-length R289 frame is authoritative even when a
        // socket-free caller reuses a backing allocation without stamping it.
        // In particular, inventory zero frames must not decode stale bytes.
        if payload.frame_end().is_none()
            && self.psize == 0
            && matches!(
                ptype,
                ServerProt289::UPDATE_INV_FULL
                    | ServerProt289::UPDATE_INV_PARTIAL
                    | ServerProt289::UPDATE_INV_STOP_TRANSMIT
                    | ServerProt289::PLAYER_INFO
                    | ServerProt289::NPC_INFO
            )
        {
            0
        } else {
            self.inbound_end(payload)
        }
    }

    fn validate_r289_frame_size(&self, ptype: i32, end: usize) {
        if let Some(&size) = usize::try_from(ptype)
            .ok()
            .and_then(|id| self.revision.server_prot_sizes().get(id))
        {
            if size >= 0 {
                assert_eq!(end, size as usize, "fixed frame length mismatch");
            }
        }
    }

    fn dispatch_r289_social_fallback(
        &mut self,
        ptype: i32,
        payload: &mut Packet,
    ) -> Option<R289Publication> {
        let publication = match ptype {
            // 289 chat filter settings: public/private/trade mode bytes
            // (client.java:2612-2619; anInt212/anInt234/anInt360).
            x if x == ServerProt289::CHAT_FILTER_SETTINGS => {
                self.apply_chat_filter_settings(payload);
                R289Publication {
                    chat: true,
                    ..Default::default()
                }
            }
            // UPDATE_IGNORELIST: one g8 user hash per entry
            // (client.java:3372-3378).
            x if x == ServerProt289::UPDATE_IGNORELIST => {
                self.apply_update_ignorelist(payload, self.psize);
                R289Publication::default()
            }
            // FRIENDLIST_LOADED: social-server status byte
            // (client.java:3471-3475).
            x if x == ServerProt289::FRIENDLIST_LOADED => {
                self.apply_friendlist_loaded(payload);
                R289Publication::default()
            }
            // MESSAGE_GAME: login welcome and server notices (client.java
            // message-game branch; engine MessageGameEncoder).
            x if x == ServerProt289::MESSAGE_GAME => {
                self.apply_message_game(payload);
                R289Publication::default()
            }
            // CAM_RESET: leave cutscene camera and clear camera shakes.
            x if x == ServerProt289::CAM_RESET => {
                self.apply_cam_reset(payload);
                R289Publication::default()
            }
            // MINIMAP_TOGGLE: one-byte minimap lock state.
            x if x == ServerProt289::MINIMAP_TOGGLE => {
                self.apply_minimap_toggle(payload);
                R289Publication::default()
            }
            // SET_PLAYER_OP: index, priority, newline-terminated option.
            x if x == ServerProt289::SET_PLAYER_OP => {
                let index = payload.g1();
                let priority = payload.g1();
                let op = payload.gjstr();
                if (1..=5).contains(&index) {
                    self.player_op[(index - 1) as usize] =
                        (!op.eq_ignore_ascii_case("null")).then_some(op);
                    self.player_op_priority[(index - 1) as usize] = priority == 0;
                }
                R289Publication::default()
            }
            _ => return None,
        };
        self.ptype = -1;
        Some(publication)
    }

    fn dispatch_r289_interface_fallback(
        &mut self,
        ptype: i32,
        payload: &mut Packet,
    ) -> Option<R289Publication> {
        match ptype {
            x if x == ServerProt289::IF_CLOSE => self.apply_if_close(),
            x if x == ServerProt289::IF_SETTAB => self.apply_r289_set_tab(payload),
            x if x == ServerProt289::IF_SETTEXT => self.apply_r289_set_text(payload),
            x if x == ServerProt289::IF_SETANIM => self.apply_r289_set_anim(payload),
            x if x == ServerProt289::IF_SETCOLOUR => self.set_interface_colour(payload),
            x if x == ServerProt289::IF_OPENMAIN_SIDE => self.apply_if_openmain_side(payload),
            x if x == ServerProt289::IF_OPENSIDE => self.apply_if_openside(payload),
            x if x == ServerProt289::IF_OPENOVERLAY => self.apply_if_openoverlay(payload),
            _ => return None,
        }
        self.ptype = -1;
        Some(R289Publication::default())
    }

    fn apply_r289_set_tab(&mut self, payload: &mut Packet) {
        // IF_SETTAB: component id and side-tab index.
        let com_id = payload.g2();
        let tab = payload.g1();
        if (0..14).contains(&tab) {
            self.side_icon[tab as usize] = com_id;
            self.redraw_side = true;
            self.redraw_icons = true;
        }
    }

    fn apply_r289_set_text(&mut self, payload: &mut Packet) {
        // IF_SETTEXT: g2 + newline string (client.java:2638-2646).
        let com_id = payload.g2();
        let text = payload.gjstr();
        let on_active_tab = self
            .if_(com_id as usize)
            .is_some_and(|com| com.layer_id == self.side_icon[self.active_icon as usize]);
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.text = text;
            if on_active_tab {
                self.redraw_side = true;
            }
        }
    }

    fn apply_r289_set_anim(&mut self, payload: &mut Packet) {
        // IF_SETANIM: g2 + signed g2 (client.java:2722-2732).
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
}
