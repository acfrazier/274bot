// Focused Client implementation slice.
use super::*;

mod audio_zone;
mod interface;
mod state;

impl Client {
    pub(super) fn set_interface_colour(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        let colour = payload.g2();
        let r = (colour >> 10) & 0x1f;
        let g = (colour >> 5) & 0x1f;
        let b = colour & 0x1f;
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            com.colour = (r << 19) + (g << 11) + (b << 3);
        }
    }

    pub(crate) fn dispatch_packet(&mut self, ptype: i32, payload: &mut Packet) {
        // Established R274 path; R289 is decoded separately by handle_packet.
        if self.dispatch_274_interface_a(ptype, payload)
            || self.dispatch_274_interface_b(ptype, payload)
            || self.dispatch_274_interface_c(ptype, payload)
            || self.dispatch_274_state_a(ptype, payload)
            || self.dispatch_274_state_b(ptype, payload)
            || self.dispatch_274_state_c(ptype, payload)
            || self.dispatch_274_audio_zone(ptype, payload)
        {
            return;
        }
        // Java/TS report unknown opcodes to the world and log out
        eprintln!(
            "T1 - {ptype},{} - {},{}",
            self.psize, self.ptype1, self.ptype2
        );
        self.protocol_logout("T1");
    }
}
