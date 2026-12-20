//! Revision-dispatched outbound protocol encoders.
//!
//! Every outbound packet whose wire layout differs between legacy (`R274`/`R289`)
//! and `R377` routes through this module so `action_*`, `social`, `walk`,
//! `interfaces`, `login`, `runtime_loops`, and `update/loops` stay free of
//! scattered `if self.revision.is_377()` branches.

use super::super::outbound_377;
use super::*;

#[path = "outbound/actions.rs"]
mod actions;
#[path = "outbound/session.rs"]
mod session;

impl Client {
    /// Emit `IF_BUTTON` for `component`.
    pub(super) fn emit_if_button(&mut self, component: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::IF_BUTTON));
            self.out.p2(component);
        } else {
            outbound_377::if_button(&mut self.out, component);
        }
    }

    /// Emit `RESUME_PAUSEBUTTON` for `component`.
    pub(super) fn emit_resume_pausebutton(&mut self, component: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out
                .p1_enc(self.client_opcode(ClientProt::RESUME_PAUSEBUTTON));
            self.out.p2(component);
        } else {
            outbound_377::resume_pausebutton_377(&mut self.out, component);
        }
    }

    /// Emit `INV_BUTTOND` (inventory item drag).
    pub(super) fn emit_inv_buttond(&mut self, mode: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTOND));
            self.out.p2(self.obj_drag_com_id);
            self.out.p2(self.obj_drag_slot);
            self.out.p2(self.hovered_slot);
            self.out.p1(mode);
        } else {
            outbound_377::inv_buttond_377(
                &mut self.out,
                self.obj_drag_com_id,
                self.obj_drag_slot,
                self.hovered_slot,
                mode,
            );
        }
    }

    /// Emit `IDK_SAVEDESIGN`.
    pub(super) fn emit_idk_savedesign(&mut self) {
        let gender = if self.idk_design_gender { 0 } else { 1 };
        if self.revision.spec().uses_legacy_wire {
            self.out
                .p1_enc(self.client_opcode(ClientProt::IDK_SAVEDESIGN));
            self.out.p1(gender);
            for i in 0..7 {
                self.out.p1(self.idk_design_part[i]);
            }
            for i in 0..5 {
                self.out.p1(self.idk_design_colour[i]);
            }
        } else {
            outbound_377::idk_savedesign_377(
                &mut self.out,
                gender,
                &self.idk_design_part,
                &self.idk_design_colour,
            );
        }
    }

    /// Emit `MAP_BUILD_COMPLETE`.
    pub(super) fn emit_map_build_complete(&mut self) {
        if self.revision.spec().uses_legacy_wire {
            self.out
                .p1_enc(self.client_opcode(ClientProt::MAP_BUILD_COMPLETE));
        } else {
            outbound_377::map_build_complete(&mut self.out);
        }
    }

    /// Emit `IDLE_TIMER`.
    pub(super) fn emit_idle_timer(&mut self) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::IDLE_TIMER));
        } else {
            outbound_377::idle_timer_377(&mut self.out);
        }
    }

    /// Emit `NO_TIMEOUT`.
    pub(super) fn emit_no_timeout(&mut self) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
        } else {
            outbound_377::no_timeout(&mut self.out);
        }
    }

    /// Emit `CLIENT_CHEAT`.
    pub(super) fn emit_client_cheat(&mut self, command: &str) {
        if self.revision.spec().uses_legacy_wire {
            let opcode = self.client_opcode(ClientProt::CLIENT_CHEAT);
            self.out.p1_enc(opcode);
            self.out.p1((command.len() + 1) as i32);
            self.out.pjstr(command);
        } else {
            outbound_377::client_cheat_377(&mut self.out, command);
        }
    }

    /// Emit `MESSAGE_PRIVATE`.
    pub(super) fn emit_private_message(&mut self) {
        if self.revision.spec().uses_legacy_wire {
            self.out
                .p1_enc(self.client_opcode(ClientProt::MESSAGE_PRIVATE));
            self.out.p1(0);
            let start = self.out.pos;
            self.out.p8(self.social_userhash);
            WordPack::pack(&mut self.out, &self.social_input);
            self.out.psize1((self.out.pos - start) as i32);
        } else {
            outbound_377::message_private_377(
                &mut self.out,
                self.social_userhash,
                &self.social_input,
            );
        }
    }

    /// Emit `MESSAGE_PUBLIC`.
    pub(super) fn emit_public_chat(&mut self, colour: i32, effect: i32, body: &str) {
        if self.revision.spec().uses_legacy_wire {
            self.out
                .p1_enc(self.client_opcode(ClientProt::MESSAGE_PUBLIC));
            self.out.p1(0);
            let start = self.out.pos;
            self.out.p1(colour);
            self.out.p1(effect);
            WordPack::pack(&mut self.out, body);
            self.out.psize1((self.out.pos - start) as i32);
        } else {
            outbound_377::message_public_377(&mut self.out, colour, effect, body);
        }
    }
}
