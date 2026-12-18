//! Outbound packet buffer, stream write, and keepalive watchdog operations.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use client::io::PacketObserver;

use super::Client;

impl Client {
    /// Install or clear the observer of every outbound packet.
    pub fn set_outbound_observer(&mut self, observer: Option<Arc<dyn PacketObserver>>) {
        self.0.out.set_observer(observer);
    }

    /// Write the outbound buffer's pending bytes to the stream; `None` when disconnected.
    pub fn write_outbound(&mut self) -> Option<io::Result<()>> {
        let raw = &mut self.0;
        let pos = raw.out.pos;
        let stream = raw.stream.as_mut()?;
        Some(stream.write(raw.out.data(), pos))
    }

    /// Reset the outbound buffer once its bytes were written or abandoned.
    pub fn discard_outbound(&mut self) {
        self.0.out.pos = 0;
    }

    /// Stamp the last outbound write time read by the keepalive timer.
    pub fn set_last_outbound(&mut self, at: Instant) {
        self.0.last_outbound = at;
    }

    /// Stamp both the server-response and outbound watchdog clocks with `now`.
    pub fn refresh_watchdog(&mut self, now: Instant) {
        self.0.last_response = Some(now);
        self.0.last_outbound = now;
    }

    /// Bytes ready on the stream, `None` when disconnected.
    pub fn stream_available(&mut self) -> Option<io::Result<i32>> {
        self.0.stream.as_mut().map(|stream| stream.available())
    }
}
