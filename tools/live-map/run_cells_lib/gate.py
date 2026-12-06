"""Exclusive/shared execution gate for parallel cells."""
from __future__ import annotations

import concurrent.futures
import threading
from typing import Callable

from run_cells_lib.models import RunResult


class _CellExecutionGate:
    def __init__(self) -> None:
        self._condition = threading.Condition()
        self._active = 0
        self._exclusive_active = False
        self._waiting_exclusive = 0
        self._cancelled = False

    def cancel(self) -> None:
        with self._condition:
            self._cancelled = True
            self._condition.notify_all()

    def _wait_for_exclusive(self) -> None:
        self._waiting_exclusive += 1
        try:
            while self._active or self._exclusive_active:
                if self._cancelled:
                    raise concurrent.futures.CancelledError()
                self._condition.wait()
            if self._cancelled:
                raise concurrent.futures.CancelledError()
            self._exclusive_active = True
        finally:
            self._waiting_exclusive -= 1

    def _wait_for_shared(self) -> None:
        while self._exclusive_active or self._waiting_exclusive:
            if self._cancelled:
                raise concurrent.futures.CancelledError()
            self._condition.wait()
        if self._cancelled:
            raise concurrent.futures.CancelledError()
        self._active += 1

    def _release(self, exclusive: bool) -> None:
        with self._condition:
            if exclusive:
                self._exclusive_active = False
            else:
                self._active -= 1
            self._condition.notify_all()

    def run(
        self, operation: Callable[[], list[RunResult]], *, exclusive: bool
    ) -> list[RunResult]:
        with self._condition:
            if self._cancelled:
                raise concurrent.futures.CancelledError()
            if exclusive:
                self._wait_for_exclusive()
            else:
                self._wait_for_shared()
        try:
            return operation()
        finally:
            self._release(exclusive)