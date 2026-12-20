use super::super::client::Client;
use super::*;
use crate::io::{ClientProt377, Packet};

impl Client {
    /// Emit one revision-377 game-click step without probing stale local collision.
    ///
    /// The caller must have opened a door and checked that the destination is
    /// an adjacent cardinal tile. Server collision still decides movement.
    /// Other revisions and coordinates outside the unsigned wire range refuse
    /// before writing a byte or advancing ISAAC.
    pub fn write_pending_door_step_377(&mut self, absolute_x: i32, absolute_z: i32) -> bool {
        if self.revision() != crate::io::ClientRevision::R377
            || !(0..=i32::from(u16::MAX)).contains(&absolute_x)
            || !(0..=i32::from(u16::MAX)).contains(&absolute_z)
        {
            return false;
        }
        movement_377(
            &mut self.out,
            0,
            absolute_x,
            absolute_z,
            false,
            std::iter::empty(),
        )
    }

    /// Select Java 377's missing-wave `signlink.reporterror` behavior.
    ///
    /// Java defaults to reporting the wave id. Returns false and leaves the
    /// state unchanged for clients using another revision.
    pub fn set_synth_error_reporting_377(&mut self, enabled: bool) -> bool {
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return false;
        };
        state.synth_error_reporting_disabled = !enabled;
        true
    }

    /// Java `OPOBJ2` counts every action, including a failed approach.
    ///
    /// Java: `Client.java:10333-10353`.
    pub(crate) fn opobj2_packet_377(&mut self, object: i32, x: i32, z: i32) {
        self.oplogic1 += 1;
        if self.oplogic1 >= 120 {
            self.out.p1_enc(ClientProt377::ANTICHEAT_OPLOGIC1.id);
            self.out.p4(0);
            self.oplogic1 = 0;
        }
        self.out.p1_enc(ClientProt377::OPOBJ2.id);
        self.out.p2(x);
        p2_alt2(&mut self.out, z);
        p2_alt3(&mut self.out, object);
    }

    /// Java `OPHELD4` counts actions, not the legacy location counter.
    ///
    /// Java: `Client.java:9696-9708`.
    pub(crate) fn opheld4_packet_377(&mut self, object: i32, slot: i32, component: i32) {
        self.oplogic2 += 1;
        if self.oplogic2 >= 62 {
            self.out.p1_enc(ClientProt377::ANTICHEAT_OPLOGIC2.id);
            self.out.p1(206);
            self.oplogic2 = 0;
        }
        self.out.p1_enc(ClientProt377::OPHELD4.id);
        p2_alt1(&mut self.out, slot);
        p2_alt2(&mut self.out, object);
        self.out.p2(component);
    }

    /// Java `OPNPC3` sums NPC slots after the entity guard and approach attempt.
    ///
    /// Java: `Client.java:9960-9978`.
    pub(crate) fn opnpc3_packet_377(&mut self, npc_index: i32) {
        self.oplogic3 += npc_index;
        if self.oplogic3 >= 143 {
            self.out.p1_enc(ClientProt377::ANTICHEAT_OPLOGIC3.id);
            self.out.p4(0);
            self.oplogic3 = 0;
        }
        opnpc3_377(&mut self.out, npc_index);
    }

    /// Java `OPHELD1` sums object IDs, not inventory slots or components.
    ///
    /// Java: `Client.java:9746-9758`.
    pub(crate) fn opheld1_packet_377(&mut self, object: i32, slot: i32, component: i32) {
        self.oplogic5 += object;
        if self.oplogic5 >= 115 {
            self.out.p1_enc(ClientProt377::ANTICHEAT_OPLOGIC5.id);
            self.out.p1(125);
            self.oplogic5 = 0;
        }
        self.out.p1_enc(ClientProt377::OPHELD1.id);
        p2_alt2(&mut self.out, component);
        p2_alt1(&mut self.out, slot);
        p2_alt1(&mut self.out, object);
    }

    /// Java `getTopLevel`: count only while the camera pitch is below 310.
    ///
    /// Java: `Client.java:6227-6247`.
    pub(crate) fn top_level_packet_377(&mut self, camera_pitch: i32) {
        if camera_pitch >= 310 {
            return;
        }
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        state.cyclelogic1 += 1;
        if state.cyclelogic1 > 1457 {
            state.cyclelogic1 = 0;
            let random_word = (crate::core::build::random_float() * 65536.0) as u16;
            let random_byte1 = (crate::core::build::random_float() * 256.0) as u8;
            let include_optional_word = (crate::core::build::random_float() * 2.0) as i32 == 0;
            let random_byte2 = (crate::core::build::random_float() * 256.0) as u8;
            anticheat_cyclelogic1_377(
                &mut self.out,
                random_word,
                random_byte1,
                include_optional_word,
                random_byte2,
            );
        }
    }

    /// Java `pushProjectiles` increments on each call and emits every 52 calls.
    ///
    /// Java: `Client.java:6137-6171`.
    pub(crate) fn projectiles_packet_377(&mut self) {
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        state.cyclelogic5 += 1;
        if state.cyclelogic5 > 51 {
            state.cyclelogic5 = 0;
            anticheat_cyclelogic5_377(&mut self.out);
        }
    }

    /// Java `draw3DEntityElements` counts only while the reboot timer is active.
    ///
    /// Java: `Client.java:6683-6698`.
    pub(crate) fn system_update_packet_377(&mut self) {
        if self.reboot_timer == 0 {
            return;
        }
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        state.cyclelogic3 += 1;
        if state.cyclelogic3 > 112 {
            state.cyclelogic3 = 0;
            anticheat_cyclelogic3_377(&mut self.out);
        }
    }

    /// Java `handleChatModeInput` returns unless the current click is left.
    ///
    /// Java: `Client.java:4512-4563`.
    pub(crate) fn chat_mode_packet_377(&mut self) {
        if self.shell.mouse_click_button != 1 {
            return;
        }
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        state.cyclelogic6 += 1;
        if state.cyclelogic6 > 161 {
            state.cyclelogic6 = 0;
            anticheat_cyclelogic6_377(&mut self.out);
        }
    }

    /// Java `mainredraw` increments this counter only inside `redrawFrame`.
    ///
    /// Java: `Client.java:5720-5747`.
    pub(crate) fn redraw_frame_packet_377(&mut self) {
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        state.cyclelogic2 += 1;
        if state.cyclelogic2 > 85 {
            state.cyclelogic2 = 0;
            anticheat_cyclelogic2_377(&mut self.out);
        }
    }

    /// Java `createMinimap` increments after its minimap location drawing pass.
    ///
    /// Java: `Client.java:3708-3750`.
    pub(crate) fn minimap_buffer_packet_377(&mut self) {
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        state.cyclelogic4 += 1;
        if state.cyclelogic4 > 177 {
            state.cyclelogic4 = 0;
            anticheat_cyclelogic4_377(&mut self.out);
        }
    }
}

/// Emit Java `ANTICHEAT_CYCLELOGIC2` from the full-frame redraw counter.
///
/// Java: `Client.java:5742-5747`.
pub(crate) fn anticheat_cyclelogic2_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::ANTICHEAT_CYCLELOGIC2.id);
}

/// Emit Java `ANTICHEAT_CYCLELOGIC4` from the completed minimap build.
///
/// Java: `Client.java:3744-3749`.
pub(crate) fn anticheat_cyclelogic4_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::ANTICHEAT_CYCLELOGIC4.id);
    packet.p3(2657152);
}

/// Emit Java's bodyless `ANTICHEAT_CYCLELOGIC5` after projectile processing.
///
/// Java: `Client.java:6166-6171`.
pub(crate) fn anticheat_cyclelogic5_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::ANTICHEAT_CYCLELOGIC5.id);
}

impl Client {
    /// Open Java 377's chatback mode-2 name prompt.
    ///
    /// Java: `Client.java:7478-7485`.
    pub(crate) fn open_name_dialog_377(&mut self) {
        self.social_input_open = false;
        self.dialog_input_open = true;
        self.dialog_input.clear();
        if let Some(state) = self.revision_state.r377_outbound_mut() {
            state.name_dialog_open = true;
        }
        self.redraw_chat = true;
    }

    /// Open Java 377's amount prompt and leave name-dialog mode.
    pub(crate) fn open_count_dialog_377(&mut self) {
        self.social_input_open = false;
        self.dialog_input_open = true;
        self.dialog_input.clear();
        self.clear_name_dialog_mode_377();
        self.redraw_chat = true;
    }
    /// Clear the revision-377 name mode when another prompt or modal replaces it.
    pub(crate) fn clear_name_dialog_mode_377(&mut self) {
        if let Some(state) = self.revision_state.r377_outbound_mut() {
            state.name_dialog_open = false;
        }
    }

    pub(crate) fn name_dialog_open_377(&self) -> bool {
        self.dialog_input_open
            && self
                .revision_state
                .r377_outbound()
                .is_some_and(|state| state.name_dialog_open)
    }

    pub(crate) fn synth_error_reporting_enabled_377(&self) -> bool {
        self.revision_state
            .r377_outbound()
            .is_some_and(|state| !state.synth_error_reporting_disabled)
    }

    /// Consume one Java 377 mode-2 name-dialog key.
    ///
    /// Java: `Client.java:4903-4923`.
    pub(crate) fn consume_name_dialog_key_377(&mut self, key: i32) {
        if (32..=122).contains(&key) && self.dialog_input.len() < 12 {
            self.dialog_input
                .push(char::from_u32(key as u32).expect("key range-checked to ASCII"));
            self.redraw_chat = true;
        }

        if key == 8 && !self.dialog_input.is_empty() {
            self.dialog_input.pop();
            self.redraw_chat = true;
        }

        if key == 13 || key == 10 {
            if !self.dialog_input.is_empty() {
                resume_p_namedialog_377(&mut self.out, &self.dialog_input);
            }
            self.clear_name_dialog_mode_377();
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }
    }

    /// Reset the Java input fields after cold login acceptance.
    ///
    /// Java: `Client.java:2742-2746,2761-2762`.
    pub(crate) fn cold_login_input_377(&mut self) {
        if let Some(state) = self.revision_state.r377_outbound_mut() {
            state.last_click_time = 0;
            state.duplicates = 0;
            state.focus = true;
        }
        self.shell.focused = true;
        self.shell.idle_cycles = 0;
        if let Some(shared) = &self.shell.mouse_samples {
            shared
                .lock()
                .expect("mouse samples lock poisoned")
                .samples
                .clear();
        }
    }

    fn mouse_packet_377(&mut self) {
        let tracked = self.mouse_tracked;
        let click_button = self.shell.mouse_click_button;
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        if let Some(shared) = &self.shell.mouse_samples {
            let mut recorder = shared.lock().expect("mouse samples lock poisoned");
            mouse_move_377(
                &mut self.out,
                state,
                tracked,
                click_button,
                Some(&mut recorder.samples),
            );
        } else {
            mouse_move_377(&mut self.out, state, tracked, click_button, None);
        }
    }

    /// Emit the ordinary Java input packets for one in-game session pass.
    ///
    /// Java: `Client.java:3033-3159`.
    pub(crate) fn input_packets_377(&mut self) {
        self.mouse_packet_377();
        let Some(state) = self.revision_state.r377_outbound_mut() else {
            return;
        };
        if self.shell.mouse_click_button != 0 {
            mouse_click_377(
                &mut self.out,
                state,
                self.shell.mouse_click_button,
                self.shell.mouse_click_x,
                self.shell.mouse_click_y,
                self.shell.mouse_click_time,
            );
        }

        state.camera_delay = state.camera_delay.saturating_sub(1);
        if self.shell.key_held[1..=4].contains(&1) {
            state.camera_pending = true;
        }
        if state.camera_pending && state.camera_delay == 0 {
            state.camera_delay = 20;
            state.camera_pending = false;
            camera_position_377(
                &mut self.out,
                self.orbit_camera_pitch,
                self.orbit_camera_yaw,
            );
        }

        if state.focus != self.shell.focused {
            state.focus = self.shell.focused;
            focus_377(&mut self.out, self.shell.focused);
        }
    }
}
