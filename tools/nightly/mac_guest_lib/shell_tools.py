"""Cutoff parsing, shell quoting, and the subprocess wrappers every module shares.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import datetime as dt
import os
import re
import subprocess
from pathlib import Path
from typing import Dict, Optional, Sequence, Tuple

import nightly_mac_guest

def parse_cutoff_local(value: Optional[str]) -> Optional[Tuple[int, int]]:
    if value is None or value == "":
        return None
    if not re.fullmatch(r"(?:[01]\d|2[0-3]):[0-5]\d", value):
        raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_CUTOFF_LOCAL must use 24-hour HH:MM local time")
    hour, minute = (int(part) for part in value.split(":"))
    return hour, minute



def next_cutoff(moment: dt.datetime, cutoff: Optional[Tuple[int, int]]) -> Optional[dt.datetime]:
    if cutoff is None:
        return None
    local = moment.astimezone()
    clock = dt.time(cutoff[0], cutoff[1])
    target = dt.datetime.combine(local.date(), clock).astimezone()
    if target < local:
        next_day = local.date() + dt.timedelta(days=1)
        target = dt.datetime.combine(next_day, clock).astimezone()
    return target



def shell_quote(value: str) -> str:
    import shlex
    return shlex.quote(value)



def run_command(args: Sequence[str], *, cwd: Optional[Path] = None,
                env: Optional[Dict[str, str]] = None, check: bool = True,
                timeout: Optional[float] = None) -> subprocess.CompletedProcess:
    result = subprocess.run(
        list(args), cwd=str(cwd) if cwd else None, env=env,
        text=True, capture_output=True, check=False, timeout=timeout,
    )
    if check and result.returncode:
        detail = (result.stderr or result.stdout or "").strip()
        raise nightly_mac_guest.NightlyError(f"command failed ({result.returncode}): {args[0]}: {detail}")
    return result



def git_env() -> Dict[str, str]:
    env = os.environ.copy()
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["GCM_INTERACTIVE"] = "never"
    return env



def git(args: Sequence[str], *, check: bool = True,
        timeout: Optional[float] = None) -> subprocess.CompletedProcess:
    return nightly_mac_guest.run_command(
        ["git", "-c", "credential.helper=", *args], env=nightly_mac_guest.git_env(), check=check,
        timeout=timeout)
