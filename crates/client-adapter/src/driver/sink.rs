//! Live `api::prot::Out` packet sink and packet checkpoint helper.

use api::interact::PacketCheckpoint;
use api::prot::Out;
use client::io::{Isaac, Packet};

use crate::client_handle::Client;

/// Adapter implementing `api::prot::Out` over a live `client::io::Packet`.
pub struct PacketSink<'a>(pub &'a mut Packet);

impl Out for PacketSink<'_> {
    fn p1_enc(&mut self, opcode: i32) {
        self.0.p1_enc(opcode);
    }

    fn p1(&mut self, value: i32) {
        self.0.p1(value);
    }

    fn p2(&mut self, value: i32) {
        self.0.p2(value);
    }

    fn p4(&mut self, value: i32) {
        self.0.p4(value);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn pjstr(&mut self, s: &str) {
        self.0.pjstr(s);
    }

    fn pbytes(&mut self, bytes: &[u8]) {
        self.0.pdata(bytes, 0, bytes.len());
    }

    fn finish_packet(&mut self) {
        self.0.finish_packet();
    }
}

pub(super) struct ClientCheckpointState {
    pub(super) start: usize,
    pub(super) cipher: Option<Isaac>,
}

/// Capture a packet checkpoint for a live `Client`.
pub fn capture_packet_checkpoint(client: &Client) -> PacketCheckpoint {
    let out = &client.raw().out;
    PacketCheckpoint::new(ClientCheckpointState {
        start: out.pos,
        cipher: out.random.clone(),
    })
}
