"""The FIFO delay queue: one per connection direction, with bounded bytes."""

from __future__ import annotations

import collections
import os
import select
import sys
import threading
import time

# macOS <sys/event.h>: launchd background agents coalesce pthread_cond_timedwait
# timers by 100%+ (turning a 50 ms wait into ~110 ms). EVFILT_TIMER with
# NOTE_CRITICAL opts out of coalescing; EVFILT_USER wakes the wait on abort().
_DARWIN_KQUEUE = sys.platform == "darwin" and hasattr(select, "kqueue")
_EVFILT_USER = -10
_NOTE_NSECONDS = 0x00000004
_NOTE_CRITICAL = 0x00000020
_NOTE_TRIGGER = 0x01000000
_EV_TIMER_ID = 1
_EV_ABORT_ID = 2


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
        self._kq = None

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
            if self._kq is not None:
                self._kq.control([select.kevent(_EV_ABORT_ID, filter=_EVFILT_USER,
                                                flags=0, fflags=_NOTE_TRIGGER)], 0)

    def close_waiter(self) -> None:
        """Close the consumer's macOS kqueue fd after the sender loop stops."""
        with self._cond:
            kq, self._kq = self._kq, None
        if kq is not None:
            kq.close()

    def pop_wait(self) -> tuple[float, bytes] | None:
        """Next (arrival, data) once its release time passes; None at end."""
        with self._cond:
            while True:
                if self._aborted or (self._eof and not self._items):
                    kq, self._kq = self._kq, None
                    break
                if not self._items:
                    self._cond.wait(timeout=0.5)
                    continue
                ready = self._pop_ready()
                if ready is None:
                    continue
                return ready
        if kq is not None:
            kq.close()
        return None

    def _ensure_kqueue(self):
        if self._kq is None:
            kq = select.kqueue()
            kq.control([select.kevent(_EV_ABORT_ID, filter=_EVFILT_USER,
                                      flags=select.KQ_EV_ADD | select.KQ_EV_CLEAR)], 0)
            self._kq = kq
        return self._kq

    def _wait_for_release(self, wait: float) -> None:
        if not _DARWIN_KQUEUE:
            self._cond.wait(timeout=wait)
            return
        kq = self._ensure_kqueue()
        timer = select.kevent(
            _EV_TIMER_ID,
            filter=select.KQ_FILTER_TIMER,
            flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
            fflags=_NOTE_CRITICAL | _NOTE_NSECONDS,
            data=max(1, int(wait * 1_000_000_000)),
        )
        self._cond.release()
        try:
            events = kq.control([timer], 1, None)
        finally:
            self._cond.acquire()
        for event in events:
            if event.flags & select.KQ_EV_ERROR:
                raise OSError(event.data, os.strerror(event.data))

    def _pop_ready(self) -> tuple[float, bytes] | None:
        release, arrival, data = self._items[0]
        wait = release - time.monotonic()
        if wait > 0:
            self._wait_for_release(wait)
            return None
        self._items.popleft()
        self._bytes -= len(data)
        return arrival, data