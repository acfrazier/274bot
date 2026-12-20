//! Revision-dispatched session lifecycle, telemetry, and anticheat hooks.

use super::super::super::outbound_377;
use super::super::*;

impl Client {
    /// Reset cold-login input capture for the active revision.
    pub(crate) fn on_cold_login_input(&mut self) {
        if self.revision.spec().uses_legacy_wire {
            self.cold_login_input_289();
        } else {
            self.cold_login_input_377();
        }
    }

    /// Emit per-pass input telemetry packets (`EVENT_MOUSE_*`, camera, focus).
    pub(crate) fn emit_input_packets(&mut self) {
        if self.revision.spec().uses_legacy_wire {
            self.input_packets_289();
        } else {
            self.input_packets_377();
        }
    }

    /// Advance the per-pass legacy `ANTICHEAT_CYCLELOGIC7` counter.
    pub(crate) fn tick_cyclelogic7(&mut self) {
        let Some(state) = self.revision_state.legacy_mut() else {
            return;
        };
        state.cyclelogic7 += 1;
        if state.cyclelogic7 > 62 {
            state.cyclelogic7 = 0;
            self.out
                .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC7));
        }
    }

    /// Advance the per-poll legacy `ANTICHEAT_CYCLELOGIC4` counter.
    pub(crate) fn tick_cyclelogic4(&mut self) {
        let Some(state) = self.revision_state.legacy_outbound_mut() else {
            return;
        };
        state.cyclelogic4 += 1;
        if state.cyclelogic4 > 192 {
            state.cyclelogic4 = 0;
            self.out
                .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC4));
            self.out.p1(232);
        }
    }

    /// Advance the crosshair-draw legacy `ANTICHEAT_CYCLELOGIC5` counter.
    pub(crate) fn tick_cyclelogic5(&mut self) {
        let Some(state) = self.revision_state.legacy_outbound_mut() else {
            return;
        };
        state.cyclelogic5 += 1;
        if state.cyclelogic5 > 57 {
            state.cyclelogic5 = 0;
            self.out
                .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC5));
        }
    }

    /// Emit the R377 chat-mode anticheat packet when active (no-op on legacy).
    pub(crate) fn tick_chat_mode_anticheat(&mut self) {
        if !self.revision.spec().uses_legacy_wire {
            self.chat_mode_packet_377();
        }
    }

    /// Emit the R377 full-redraw anticheat packet when active (no-op on legacy).
    pub(crate) fn on_redraw_frame_complete(&mut self) {
        if self.revision.spec().emits_redraw_frame_packet {
            self.redraw_frame_packet_377();
        }
    }

    /// Emit the R377 roof/top-level camera anticheat packet when active.
    pub(crate) fn on_top_level_camera(&mut self, camera_pitch: i32) {
        if !self.revision.spec().uses_legacy_wire {
            self.top_level_packet_377(camera_pitch);
        }
    }

    /// Emit the R377 system-update countdown anticheat packet when active.
    pub(crate) fn on_system_update_draw(&mut self) {
        if !self.revision.spec().uses_legacy_wire {
            self.system_update_packet_377();
        }
    }

    /// Advance the arrival-flag `ANTICHEAT_CYCLELOGIC6` counter on legacy revisions.
    pub(crate) fn on_arrival_flag_cleared(&mut self) {
        if !self.revision.spec().uses_legacy_wire {
            return;
        }
        self.cyclelogic6 += 1;
        if self.cyclelogic6 > 122 {
            self.cyclelogic6 = 0;
            self.out
                .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC6));
            self.out.p1(62);
        }
    }

    /// Check whether an unsupported legacy outbound writer tripped the R377 gate.
    pub(crate) fn take_unmapped_outbound_opcode(&mut self) -> Option<i32> {
        self.revision_state
            .r377_outbound()
            .and_then(|state| state.unmapped.take())
    }

    /// Write the revision-specific login wrapper frame around `self.out`.
    pub(crate) fn encode_login_wrapper(&self, reconnect: bool) -> Packet {
        let mut loginout = Packet::alloc(1);
        if self.revision.spec().uses_legacy_wire {
            loginout.p1(if reconnect { 18 } else { 16 });
            loginout.p1((self.out.pos + 36 + 1 + 1 + 2) as i32);
            loginout.p1(255);
            loginout.p2(self.revision.as_i32());
            loginout.p1(if self.config.lowmem { 1 } else { 0 });
            for checksum in &self.jag_checksum[..9] {
                loginout.p4(*checksum);
            }
            loginout.pdata(self.out.data(), 0, self.out.pos);
        } else {
            outbound_377::write_login_wrapper(
                &mut loginout,
                outbound_377::LoginWrapperMode {
                    reconnect,
                    low_mem: self.config.lowmem,
                },
                &self.jag_checksum,
                &self.out,
            );
        }
        loginout
    }

    /// Emit `REPORT_ABUSE` / `SEND_SNAPSHOT` for the selected reason client code.
    pub(crate) fn emit_report_abuse(&mut self, reason: i32) {
        let userhash = JString::to_userhash(&self.report_abuse_input) as i64;
        if self.revision.spec().uses_legacy_wire {
            self.out
                .p1_enc(self.client_opcode(ClientProt::REPORT_ABUSE));
            self.out.p8(userhash);
            self.out.p1(reason);
            self.out
                .p1(if self.report_abuse_mute_option { 1 } else { 0 });
        } else {
            outbound_377::send_snapshot_377(
                &mut self.out,
                userhash,
                reason,
                self.report_abuse_mute_option,
            );
        }
    }
}
