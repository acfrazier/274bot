"""The per-connection pump: two readers, two senders, and the failure sink.

One `_ConnectionPump` owns the queues, direction stats, and shared state
for a single client/upstream connection; `ProxyServer` drives it.
"""

from __future__ import annotations

import socket
import threading
import time

from .proxy_common import GAME_FIRST_BYTE, ONDEMAND_FIRST_BYTE, Samples
from .proxy_queue import DirectionQueue


class _ReaderStopped(Exception):
    """Raised inside a reader when its direction ends; not an error."""


class _DirectionStats:
    def __init__(self) -> None:
        self.bytes = 0
        self.chunks = 0
        self.samples = Samples()


class _ConnectionPump:
    def __init__(self, server, client: socket.socket, first: bytes,
                 first_client_at: float, first_byte: int, delay_s: float) -> None:
        self.server = server
        self.client = client
        self.upstream: socket.socket | None = None
        self.first = first
        self.first_client_at = first_client_at
        self.first_byte = first_byte
        self.delay_s = delay_s
        self.c2s_queue = DirectionQueue(server.queue_max_bytes)
        self.s2c_queue = DirectionQueue(server.queue_max_bytes)
        self.c2s_stats = _DirectionStats()
        self.s2c_stats = _DirectionStats()
        self.state: dict = {"error": None, "close_reason": "eof",
                            "login_first_response_ms": None}
        self.state_lock = threading.Lock()

    def fail(self, reason: str) -> None:
        with self.state_lock:
            if self.state["error"] is None:
                self.state["error"] = reason
                self.state["close_reason"] = reason.split(":", 1)[0]
        self.c2s_queue.abort()
        self.s2c_queue.abort()
        _close(self.client)
        _close(self.upstream)

    def reader(self, src: socket.socket, queue: DirectionQueue,
               stats: _DirectionStats, first_chunk: bytes | None,
               first_arrival: float) -> None:
        pending, pending_arrival = first_chunk, first_arrival
        try:
            while True:
                if pending is None:
                    pending, pending_arrival = self._recv_chunk(src, queue)
                data, arrival = pending, pending_arrival
                pending = None
                stats.bytes += len(data)
                stats.chunks += 1
                if not queue.push(arrival, arrival + self.delay_s, data):
                    self.fail(f"queue_overflow: queue over {self.server.queue_max_bytes} bytes")
                    return
        except _ReaderStopped:
            return
        except Exception as error:  # keep the process alive; record it
            self.fail(f"reader_failed: {error!r}")

    def _recv_chunk(self, src: socket.socket, queue: DirectionQueue):
        """Next chunk; raises _ReaderStopped when this direction ends."""
        try:
            data = src.recv(self.server.chunk_bytes)
        except OSError as error:
            self._handle_read_error(error, queue)
            raise _ReaderStopped() from error
        arrival = time.monotonic()
        if data:
            return data, arrival
        queue.finish()
        raise _ReaderStopped()

    def _handle_read_error(self, error: OSError, queue: DirectionQueue) -> None:
        if self.server._stopping.is_set():
            queue.finish()
            return
        self.fail(f"read_failed: {error}")

    def sender(self, dst: socket.socket, queue: DirectionQueue,
               stats: _DirectionStats, is_server_to_client: bool) -> None:
        try:
            while True:
                item = queue.pop_wait()
                if item is None:
                    self._shutdown_write(dst)
                    return
                arrival, data = item
                send_at = time.monotonic()
                if not self._send_all(dst, data):
                    return
                self._record_sent(stats, send_at, arrival, is_server_to_client)
        except Exception as error:
            self.fail(f"sender_failed: {error!r}")
        finally:
            queue.close_waiter()

    def _record_sent(self, stats: _DirectionStats, send_at: float, arrival: float,
                     is_server_to_client: bool) -> None:
        stats.samples.add((send_at - arrival) * 1000.0)
        self._note_login_response(send_at, is_server_to_client)

    def _send_all(self, dst: socket.socket, data: bytes) -> bool:
        """Send one chunk; False when the write failed and the pump stops."""
        try:
            dst.sendall(data)
        except OSError as error:
            if not self.server._stopping.is_set():
                self.fail(f"write_failed: {error}")
            return False
        return True

    def _shutdown_write(self, dst: socket.socket) -> None:
        try:
            dst.shutdown(socket.SHUT_WR)
        except OSError:
            pass

    def _note_login_response(self, send_at: float, is_server_to_client: bool) -> None:
        if not (is_server_to_client and self.first_byte == GAME_FIRST_BYTE):
            return
        if self.state["login_first_response_ms"] is None:
            # First client byte arrival -> first server byte handed to
            # the client socket. Both queue delays are inside this span.
            self.state["login_first_response_ms"] = round(
                (send_at - self.first_client_at) * 1000.0, 3)

    def run_threads(self) -> None:
        threads = [
            threading.Thread(target=self.reader,
                             args=(self.client, self.c2s_queue, self.c2s_stats,
                                   self.first, self.first_client_at), daemon=True),
            threading.Thread(target=self.sender,
                             args=(self.upstream, self.c2s_queue, self.c2s_stats, False),
                             daemon=True),
            threading.Thread(target=self.reader,
                             args=(self.upstream, self.s2c_queue, self.s2c_stats, None, 0.0),
                             daemon=True),
            threading.Thread(target=self.sender,
                             args=(self.client, self.s2c_queue, self.s2c_stats, True),
                             daemon=True),
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()

    def record_updates(self, record: dict) -> None:
        record.update({
            "bytes_client_to_server": self.c2s_stats.bytes,
            "bytes_server_to_client": self.s2c_stats.bytes,
            "chunks_client_to_server": self.c2s_stats.chunks,
            "chunks_server_to_client": self.s2c_stats.chunks,
            "queue_delay_ms_client_to_server": self.c2s_stats.samples.summary(),
            "queue_delay_ms_server_to_client": self.s2c_stats.samples.summary(),
            "queue_high_water_bytes_client_to_server": self.c2s_queue.high_water_bytes,
            "queue_high_water_bytes_server_to_client": self.s2c_queue.high_water_bytes,
            "login_first_response_ms": self.state["login_first_response_ms"],
            "error": self.state["error"],
            "close_reason": self.state["close_reason"],
        })


def _nodelay(sock: socket.socket) -> None:
    try:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    except OSError:
        pass


def _close(sock: socket.socket | None) -> None:
    if sock is None:
        return
    try:
        sock.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass
    try:
        sock.close()
    except OSError:
        pass