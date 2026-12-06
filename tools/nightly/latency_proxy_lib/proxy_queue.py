"""The FIFO delay queue: one per connection direction, with bounded bytes."""

from __future__ import annotations

import collections
import threading
import time


class DirectionQueue:
    """One FIFO queue of chunks, each with a release time.

    `push` returns False on overflow or after close; the caller then
    aborts the connection. `finish` marks end of input: the sender drains
    the queue, then `pop_wait` returns None. `abort` discards the rest.
    """

    def __init__(self, max_bytes: int) -> None:
        self._max_bytes = max_bytes
        self._cond = threading.Condition()
        self._items: collections.deque[tuple[float, float, bytes]] = collections.deque()
        self._bytes = 0
        self.high_water_bytes = 0
        self._eof = False
        self._aborted = False

    def push(self, arrival: float, release: float, data: bytes) -> bool:
        with self._cond:
            if self._aborted or self._eof:
                return False
            if self._bytes + len(data) > self._max_bytes:
                return False
            self._items.append((release, arrival, data))
            self._bytes += len(data)
            self.high_water_bytes = max(self.high_water_bytes, self._bytes)
            self._cond.notify()
            return True

    def finish(self) -> None:
        with self._cond:
            self._eof = True
            self._cond.notify_all()

    def abort(self) -> None:
        with self._cond:
            self._aborted = True
            self._items.clear()
            self._bytes = 0
            self._cond.notify_all()

    def pop_wait(self) -> tuple[float, bytes] | None:
        """Next (arrival, data) once its release time passes; None at end."""
        with self._cond:
            while True:
                if self._aborted:
                    return None
                if self._eof and not self._items:
                    return None
                if not self._items:
                    self._cond.wait(timeout=0.5)
                    continue
                ready = self._pop_ready()
                if ready is None:
                    continue
                return ready

    def _pop_ready(self) -> tuple[float, bytes] | None:
        release, arrival, data = self._items[0]
        wait = release - time.monotonic()
        if wait > 0:
            self._cond.wait(timeout=wait)
            return None
        self._items.popleft()
        self._bytes -= len(data)
        return arrival, data