"""Shared constants, endpoint parsing, and delay-sample storage for the
nightly latency proxy. Standard library only (Python 3.10+)."""

from __future__ import annotations

GAME_FIRST_BYTE = 14
ONDEMAND_FIRST_BYTE = 15
DEFAULT_QUEUE_MAX_BYTES = 4 << 20  # 4 MiB per direction queue
DEFAULT_CHUNK_BYTES = 64 << 10  # 64 KiB per read
SAMPLE_CAP = 16384  # stored queue-delay samples per direction


def parse_endpoint(text: str) -> tuple[str, int]:
    """Parse `host:port`. Port 0 asks the OS for a free port."""
    host, sep, port_text = text.rpartition(":")
    if not sep or not host:
        raise ValueError(f"endpoint must be host:port, got {text!r}")
    try:
        port = int(port_text)
    except ValueError:
        raise ValueError(f"endpoint port is not a whole number: {text!r}") from None
    if not 0 <= port <= 65535:
        raise ValueError(f"endpoint port out of range: {text!r}")
    return host, port


def percentile(sorted_values: list[float], q: float) -> float:
    """Nearest-rank percentile of an already sorted, non-empty list."""
    index = max(0, min(len(sorted_values) - 1, int(q * len(sorted_values) + 0.5) - 1))
    if q <= 0:
        index = 0
    return sorted_values[index]


class Samples:
    """Queue-delay samples in ms with bounded storage.

    Storage halves (every second stored sample) each time it passes the
    cap, and only every `stride`-th new sample is stored after that. The
    total count and sum stay exact, so the mean stays exact. Percentiles
    come from the stored subset.
    """

    def __init__(self) -> None:
        self._stored: list[float] = []
        self._stride = 1
        self.count = 0
        self._sum = 0.0

    def add(self, value: float) -> None:
        self.count += 1
        self._sum += value
        if (self.count - 1) % self._stride:
            return
        self._stored.append(value)
        if len(self._stored) > SAMPLE_CAP:
            self._stored = self._stored[::2]
            self._stride *= 2

    def summary(self) -> dict | None:
        if not self._stored:
            return None
        ordered = sorted(self._stored)
        return {
            "p50": round(percentile(ordered, 0.50), 3),
            "p95": round(percentile(ordered, 0.95), 3),
            "mean": round(self._sum / self.count, 3),
            "samples": self.count,
        }