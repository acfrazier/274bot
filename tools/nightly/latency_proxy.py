#!/usr/bin/env python3
"""Userspace TCP delay proxy for the nightly latency lane.

The proxy sits between one cell process and the engine game port. It delays
each direction of a game connection by one fixed one-way delay, in FIFO
order, so byte order cannot change.

First-byte rule: a game login writes byte 14 first. The OnDemand update
socket writes byte 15 first and shares the game port. Byte 15 takes the
direct path with no queue delay. Byte 14 takes the delayed path. Any other
first byte takes the delayed path. The stats record names the byte value.

Fail-closed rules: a bad argument, a failed bind, or an unwritable stats
file exits nonzero before the ready file exists. A dead upstream closes the
client connection at once and writes an `upstream_unavailable` stats
record. A full delay queue closes that one connection and writes a
`queue_overflow` record. The proxy never drops bytes and continues.

The runner starts this file as a child process and owns its life cycle.
Exit paths: SIGTERM/SIGINT, or stdin close when stdin is a pipe (the runner
holds the pipe open; `/dev/null` and a terminal do not trigger this exit).

Standard library only (Python 3.10+).
"""

from __future__ import annotations

import sys
from pathlib import Path

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

from latency_proxy_lib.proxy_cli import main as cli_main
from latency_proxy_lib.proxy_common import (DEFAULT_CHUNK_BYTES,
                                            DEFAULT_QUEUE_MAX_BYTES,
                                            GAME_FIRST_BYTE,
                                            ONDEMAND_FIRST_BYTE, SAMPLE_CAP,
                                            Samples, parse_endpoint,
                                            percentile)
from latency_proxy_lib.proxy_queue import DirectionQueue
from latency_proxy_lib.proxy_server import ProxyServer


def main(argv: list[str] | None = None) -> int:
    return cli_main(argv, description=__doc__)


if __name__ == "__main__":
    sys.exit(main())