use client::io::Packet;

/// Raw encrypted sink for API internals and opt-in test recorders only.
pub trait Out {
    /// Append one ISAAC-encrypted opcode.
    fn p1_enc(&mut self, opcode: i32);
    /// Append one plaintext byte.
    fn p1(&mut self, value: i32);
    /// Append one big-endian two-byte value.
    fn p2(&mut self, value: i32);
    /// Append one big-endian four-byte value.
    fn p4(&mut self, value: i32);
    /// Append a client string with its newline terminator.
    #[cfg(any(test, feature = "test-support"))]
    fn pjstr(&mut self, s: &str);
    /// Complete a validated packet for an optional real-sink observer.
    fn finish_packet(&mut self) {}
    /// Append an already validated body without a second buffer.
    fn pbytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.p1(i32::from(byte));
        }
    }
}

impl Out for Packet {
    fn p1_enc(&mut self, opcode: i32) {
        Packet::p1_enc(self, opcode);
    }
    fn p1(&mut self, value: i32) {
        Packet::p1(self, value);
    }
    fn p2(&mut self, value: i32) {
        Packet::p2(self, value);
    }
    fn p4(&mut self, value: i32) {
        Packet::p4(self, value);
    }
    #[cfg(any(test, feature = "test-support"))]
    fn pjstr(&mut self, s: &str) {
        Packet::pjstr(self, s);
    }
    fn pbytes(&mut self, bytes: &[u8]) {
        self.pdata(bytes, 0, bytes.len());
    }
    fn finish_packet(&mut self) {
        Packet::finish_packet(self);
    }
}
