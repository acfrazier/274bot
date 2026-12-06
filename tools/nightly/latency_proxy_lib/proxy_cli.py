"""Command line for the latency proxy: argument parsing, server startup,
ready file, and the signal/stdin stop loop. The facade passes its own
module docstring as the parser description."""

from __future__ import annotations

import argparse
import os
import signal
import stat
import sys
import threading
from pathlib import Path

from .proxy_common import DEFAULT_CHUNK_BYTES, DEFAULT_QUEUE_MAX_BYTES, parse_endpoint
from .proxy_server import ProxyServer


def main(argv: list[str] | None = None, description: str = __doc__) -> int:
    parser = build_parser(description.splitlines()[0])
    args = parser.parse_args(argv)
    listen, upstream = validate_args(parser, args)
    server = ProxyServer(listen[0], listen[1], upstream[0], upstream[1],
                         args.delay_ms, args.stats, args.queue_max_bytes, args.chunk_bytes)
    try:
        port = server.start()
    except OSError as error:
        print(f"latency_proxy: startup failed: {error}", file=sys.stderr, flush=True)
        return 1
    if args.ready_file is not None and not write_ready_file(args.ready_file, port):
        server.stop()
        return 1
    run_until_stopped(server)
    return 0


def build_parser(description: str) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--listen", required=True, help="listen endpoint host:port (port 0 = free port)")
    parser.add_argument("--upstream", required=True, help="engine game endpoint host:port")
    parser.add_argument("--delay-ms", required=True, type=float,
                        help="one-way delay in ms for delayed (non-byte-15) connections")
    parser.add_argument("--stats", required=True, type=Path,
                        help="JSON Lines stats file, one record per connection close")
    parser.add_argument("--ready-file", type=Path,
                        help="write the bound port to this file after listen() succeeds")
    parser.add_argument("--queue-max-bytes", type=int, default=DEFAULT_QUEUE_MAX_BYTES,
                        help=f"per-direction queue bound (default {DEFAULT_QUEUE_MAX_BYTES})")
    parser.add_argument("--chunk-bytes", type=int, default=DEFAULT_CHUNK_BYTES,
                        help=f"max bytes per read (default {DEFAULT_CHUNK_BYTES})")
    return parser


def validate_args(parser: argparse.ArgumentParser, args):
    try:
        listen = parse_endpoint(args.listen)
        upstream = parse_endpoint(args.upstream)
    except ValueError as error:
        parser.error(str(error))
    if args.delay_ms < 0:
        parser.error("--delay-ms must be >= 0")
    if args.queue_max_bytes < 1024:
        parser.error("--queue-max-bytes must be >= 1024")
    if not 1 <= args.chunk_bytes <= (1 << 20):
        parser.error("--chunk-bytes must be between 1 and 1048576")
    if upstream[1] == 0:
        parser.error("--upstream port must not be 0")
    return listen, upstream


def write_ready_file(ready_file, port: int) -> bool:
    tmp = ready_file.with_suffix(ready_file.suffix + ".tmp")
    try:
        tmp.write_text(f"{port}\n", encoding="utf-8")
        tmp.replace(ready_file)
    except OSError as error:
        print(f"latency_proxy: ready file write failed: {error}", file=sys.stderr, flush=True)
        return False
    return True


def run_until_stopped(server: ProxyServer) -> None:
    stopping = threading.Event()
    install_signal_handlers(stopping)
    if stdin_is_pipe():
        threading.Thread(target=watch_stdin, args=(stopping,), daemon=True,
                         name="latency-proxy-stdin").start()
    stopping.wait()
    server.stop()


def install_signal_handlers(stopping: threading.Event) -> None:
    def on_signal(_signum, _frame) -> None:
        stopping.set()

    for name in ("SIGTERM", "SIGINT"):
        if not hasattr(signal, name):
            continue
        try:
            signal.signal(getattr(signal, name), on_signal)
        except (ValueError, OSError):
            pass


def stdin_is_pipe() -> bool:
    try:
        return stat.S_ISFIFO(os.fstat(0).st_mode)
    except (OSError, ValueError):
        return False


def watch_stdin(stopping: threading.Event) -> None:
    try:
        while sys.stdin.buffer.read(1):
            pass
    except (OSError, ValueError):
        pass
    stopping.set()