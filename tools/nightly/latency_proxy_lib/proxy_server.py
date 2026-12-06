"""The listening delay proxy server: accept loop and connection setup.

One `ProxyServer` instance serves many connections; each connection gets
a `_ConnectionPump` (see proxy_conn) that runs the four pump threads.
"""

from __future__ import annotations

import json
import socket
import sys
import threading
import time
from pathlib import Path

from .proxy_common import (DEFAULT_CHUNK_BYTES, DEFAULT_QUEUE_MAX_BYTES,
                           ONDEMAND_FIRST_BYTE)
from .proxy_conn import _ConnectionPump, _close, _nodelay


class ProxyServer:
    """A listening delay proxy. One instance serves many connections."""

    def __init__(self, listen_host: str, listen_port: int, upstream_host: str, upstream_port: int,
                 delay_ms: float, stats_path: Path | None,
                 queue_max_bytes: int = DEFAULT_QUEUE_MAX_BYTES,
                 chunk_bytes: int = DEFAULT_CHUNK_BYTES) -> None:
        self.listen_host = listen_host
        self.listen_port = listen_port
        self.upstream_host = upstream_host
        self.upstream_port = upstream_port
        self.delay_ms = delay_ms
        self.delay_s = delay_ms / 1000.0
        self.stats_path = stats_path
        self.queue_max_bytes = queue_max_bytes
        self.chunk_bytes = chunk_bytes
        self.port: int | None = None
        self._listener: socket.socket | None = None
        self._stats_file = None
        self._stats_lock = threading.Lock()
        self._stopping = threading.Event()
        self._accept_thread: threading.Thread | None = None
        self._conn_id_lock = threading.Lock()
        self._next_id = 0
        self._active_lock = threading.Lock()
        self._active_sockets: set[socket.socket] = set()
        self._threads: list[threading.Thread] = []

    # ------------------------------------------------------------ lifecycle

    def start(self) -> int:
        """Bind, open the stats file, and start accepting. Return the port."""
        if self.stats_path is not None:
            # Open now so an unwritable stats file fails before listen().
            self._stats_file = self.stats_path.open("a", encoding="utf-8")
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind((self.listen_host, self.listen_port))
            listener.listen(64)
        except OSError:
            listener.close()
            if self._stats_file is not None:
                self._stats_file.close()
                self._stats_file = None
            raise
        listener.settimeout(0.25)
        self._listener = listener
        self.port = listener.getsockname()[1]
        self._accept_thread = threading.Thread(target=self._accept_loop, daemon=True,
                                               name="latency-proxy-accept")
        self._accept_thread.start()
        return self.port

    def stop(self) -> None:
        self._stopping.set()
        if self._listener is not None:
            _close(self._listener)
            self._listener = None
        if self._accept_thread is not None:
            self._accept_thread.join(timeout=5)
            self._accept_thread = None
        with self._active_lock:
            sockets = list(self._active_sockets)
        for sock in sockets:
            _close(sock)
        for thread in self._threads:
            thread.join(timeout=5)
        if self._stats_file is not None:
            self._stats_file.close()
            self._stats_file = None

    # ------------------------------------------------------------ accepting

    def _accept_loop(self) -> None:
        assert self._listener is not None
        listener = self._listener
        while not self._stopping.is_set():
            try:
                client, addr = listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return  # listener closed by stop()
            with self._conn_id_lock:
                self._next_id += 1
                conn_id = self._next_id
            thread = threading.Thread(target=self._handle, args=(client, addr, conn_id),
                                      daemon=True, name=f"latency-proxy-{conn_id}")
            self._threads.append(thread)
            thread.start()

    def _register(self, sock: socket.socket) -> None:
        with self._active_lock:
            self._active_sockets.add(sock)

    def _unregister(self, sock: socket.socket) -> None:
        with self._active_lock:
            self._active_sockets.discard(sock)

    # ------------------------------------------------------------ one connection

    def _handle(self, client: socket.socket, addr, conn_id: int) -> None:
        opened_epoch = time.time()
        record = self._new_record(conn_id, addr, opened_epoch)
        _nodelay(client)
        self._register(client)
        upstreams: list[socket.socket] = []
        try:
            self._run_connection(client, record, upstreams)
        finally:
            record["closed_at_epoch"] = round(time.time(), 3)
            _close(client)
            self._unregister(client)
            for upstream in upstreams:
                _close(upstream)
                self._unregister(upstream)
            self._write_record(record)

    def _run_connection(self, client: socket.socket, record: dict, upstreams: list) -> None:
        """Serve one connection; the upstream socket joins `upstreams` the moment it exists,
        so the caller closes it even when pump setup or a pump thread start raises."""
        received = self._recv_first(client, record)
        if received is None:
            return
        first, first_client_at = received
        first_byte = first[0]
        record["first_byte"] = first_byte
        record["path"] = "direct" if first_byte == ONDEMAND_FIRST_BYTE else "delayed"
        upstream = self._connect_upstream(record)
        if upstream is None:
            return
        upstreams.append(upstream)
        delay_s = 0.0 if record["path"] == "direct" else self.delay_s
        pump = _ConnectionPump(self, client, first, first_client_at, first_byte, delay_s)
        pump.upstream = upstream
        _nodelay(upstream)
        self._register(upstream)
        pump.run_threads()
        pump.record_updates(record)

    def _new_record(self, conn_id: int, addr, opened_epoch: float) -> dict:
        return {
            "connection": conn_id,
            "client": f"{addr[0]}:{addr[1]}",
            "upstream": f"{self.upstream_host}:{self.upstream_port}",
            "first_byte": None,
            "path": "none",
            "delay_ms": self.delay_ms,
            "opened_at_epoch": round(opened_epoch, 3),
            "bytes_client_to_server": 0,
            "bytes_server_to_client": 0,
            "chunks_client_to_server": 0,
            "chunks_server_to_client": 0,
            "queue_delay_ms_client_to_server": None,
            "queue_delay_ms_server_to_client": None,
            "queue_high_water_bytes_client_to_server": 0,
            "queue_high_water_bytes_server_to_client": 0,
            "login_first_response_ms": None,
            "error": None,
            "close_reason": "client_closed_before_data",
        }

    def _recv_first(self, client: socket.socket, record: dict):
        """First client chunk and its arrival; None ends the connection."""
        try:
            first = client.recv(self.chunk_bytes)
        except OSError as error:
            if not self._stopping.is_set():
                record["error"] = f"client_read_failed: {error}"
                record["close_reason"] = "client_read_failed"
            return None
        first_client_at = time.monotonic()
        if not first:
            return None  # probe-style connect-and-close; defaults above stand
        return first, first_client_at

    def _connect_upstream(self, record: dict) -> socket.socket | None:
        try:
            upstream = socket.create_connection(
                (self.upstream_host, self.upstream_port), timeout=10)
        except OSError as error:
            record["error"] = f"upstream_unavailable: {error}"
            record["close_reason"] = "upstream_unavailable"
            return None
        upstream.settimeout(None)
        return upstream

    def _write_record(self, record: dict) -> None:
        if self._stats_file is None:
            return
        line = json.dumps(record, separators=(",", ":")) + "\n"
        try:
            with self._stats_lock:
                self._stats_file.write(line)
                self._stats_file.flush()
        except (OSError, ValueError) as error:
            # The runner fails closed on missing stats. Keep serving.
            print(f"latency_proxy: stats write failed: {error}", file=sys.stderr, flush=True)