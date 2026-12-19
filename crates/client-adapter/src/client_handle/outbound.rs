//! Outbound packet buffer, stream write, and keepalive watchdog operations.

use std::io;
#[cfg(unix)]
use std::os::fd::RawFd;
#[cfg(windows)]
use std::os::windows::io::RawSocket;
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

    /// Stream payload bytes `(read, written)`, `None` when disconnected.
    pub fn stream_traffic(&self) -> Option<(u64, u64)> {
        self.0
            .stream
            .as_ref()
            .map(|stream| (stream.bytes_in(), stream.bytes_out()))
    }

    /// The stream's reader fd for readability polls, `None` when disconnected.
    #[cfg(unix)]
    pub fn stream_fd(&self) -> Option<RawFd> {
        self.0.stream.as_ref().map(|stream| stream.fd())
    }

    /// The stream's reader socket for readability polls, `None` when disconnected.
    #[cfg(windows)]
    pub fn stream_raw_socket(&self) -> Option<RawSocket> {
        self.0.stream.as_ref().map(|stream| stream.raw_socket())
    }

    /// Whether a game stream is connected.
    pub fn stream_connected(&self) -> bool {
        self.0.stream.is_some()
    }

    /// Bytes buffered in the outbound packet, not yet written.
    pub fn outbound_len(&self) -> usize {
        self.0.out.pos
    }

    /// Tag the outbound packet observer's next records with `tick` of `session`.
    pub fn observe_outbound_tick(&self, tick: u64, session: u64) {
        self.0.out.observe_tick(tick, session);
    }

    /// Whether a connected stream has outbound bytes not yet written.
    pub fn has_unflushed_outbound(&self) -> bool {
        self.0.stream.is_some() && self.0.out.pos > 0
    }
}
