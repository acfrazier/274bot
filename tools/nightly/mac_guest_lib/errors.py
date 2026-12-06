"""Nightly error types and the controller's one log line.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations


class NightlyError(RuntimeError):
    """A required nightly operation failed."""


class DiskFloorError(NightlyError):
    """The host scratch volume is at or below its protected free-space floor."""


def log(message: str) -> None:
    print(f"nightly-mac: {message}", flush=True)
