#!/usr/bin/env python3
"""274bot nightly live run: build the frontends and run the selected cells.

The runner fetches each branch anonymously, builds with `--locked`, runs the
selected catalog cells, and writes `summary.json`, `summary.md`, per-cell
receipts and a source-side `SHA256SUMS`. `DONE` is written last.

Linux (malbec) runs two sequential jobs: the main job runs non-quest cells on
its private Engine A copy; the quest job runs only `quester_*` cells on its
separate local Engine Q copy. Both use `tui-play`.

macOS (merlot) runs main cells through `lanes,panel,tui` against already-running
Engine A, then `quester_*` cells through `panel,tui` against Engine Q. Remote
engines are checked but never started, stopped, or changed. `MAC-QUIET.lock`
prevents startup, stops active live cells promptly, and marks those cells
UNAVAILABLE.

Windows runs the main job's CI lanes and cells through `panel-play` and
`tui-play` on ConPTY, then a separate quest job on Engine B. Engine B remains
at its existing tick rate; the quest job does not set `QUESTER_TICK_MS`.

The revision-274 lane uses this same script with `NIGHTLY_REVISION=274`, a
single branch (`dev`) and its exact cell list. It reports only; it never gates
a merge or release.

The latency lane is off unless `NIGHTLY_LATENCY_BANDS` or `--latency-bands`
names RTT bands (for example `50,100,150`). When it is on, after the tui
step, the runner starts one `latency_proxy.py` per band, reruns the
`cells-latency.conf` cells through it on the latency branch only, and
classifies each band row against the same night's zero-latency result. It
reports only; it never gates a merge or release.

Standard library only (Python 3.10+); on Windows also `pywinpty` for ConPTY.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import errno
import hashlib
import json
import os
import platform
import re
import shutil
import signal
import socket
import stat
import statistics
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.request
from dataclasses import asdict, dataclass, field
from pathlib import Path, PurePosixPath
from typing import Callable, Iterator
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

IS_MAC = sys.platform == "darwin"
IS_WINDOWS = os.name == "nt"
if IS_WINDOWS:
    import msvcrt
else:
    import fcntl
    import pty
    import struct
    import termios


def env_flag(name: str, default: bool) -> bool:
    return os.environ.get(name, "1" if default else "0") not in ("", "0", "false", "no")


HERE = Path(__file__).resolve().parent
DEFAULT_ROOT = r"C:\274bot-nightly" if IS_WINDOWS else (
    "/Volumes/dev-scratch/274bot-nightly-mac" if IS_MAC else "/srv/nightly")
ROOT = Path(os.environ.get("NIGHTLY_ROOT", DEFAULT_ROOT))
REPO_URL = os.environ.get("NIGHTLY_REPO", "https://github.com/acfrazier/274bot")
RUNNER_REPO = HERE.parent.parent
NAV_274_REQUIRED_CONTENT = RUNNER_REPO / "crates" / "nav-planner" / "src" / "required-content-274.tsv"
PURGED_DATA_DIR = Path(os.environ.get("NIGHTLY_PURGED_DATA_DIR") or str(ROOT / "purged-data"))


# Engine A is the non-Windows revision-289 pack. Engine B has its own
# verified revision-289 identity after content patch 0002.
ENGINE_A_289_CRC_SHA256 = (
    "687190c8ef08bb94a1422f4262d62bb7a76a55dfe0634ea43f0e63e0235dc623"
)
ENGINE_B_289_CRC_SHA256 = (
    "5f8a00094e8eb02dd00d703e99a073071d0349a8731f43dffa0bdaae36fa6c69"
)


def revision_defaults(revision: str, windows: bool) -> dict:
    """The settings a game revision implies, before any specific override.

    289 is the production revision. Non-Windows jobs keep the established
    289 pack identity. Windows jobs use Engine B's rebuilt identity. Revision
    274 has a separate launch profile, cache directory (`unpack` instead of
    `unpack-289`), and run-folder suffix. It has no pinned CRC identity.
    """
    if revision not in ("274", "289"):
        raise ValueError(f"revision must be 274 or 289, got {revision!r}")
    suffix = "-windows" if windows else ""
    if revision != "289":
        suffix = f"-{revision}{suffix}"
    return {
        "profile": f"local-{revision}",
        "unpack_dir": "unpack-289" if revision == "289" else "unpack",
        "run_suffix": suffix,
        "engine_crc_sha256": (
            (ENGINE_B_289_CRC_SHA256 if windows else ENGINE_A_289_CRC_SHA256)
            if revision == "289" else ""),
    }


def job_defaults(job: str, windows: bool, revision: str, root: Path, mac: bool = False) -> dict:
    """Return engine and identity settings for the selected nightly job."""
    if job not in ("main", "quest"):
        raise ValueError(f"nightly job must be main or quest, got {job!r}")
    revision_config = revision_defaults(revision, windows)
    if windows:
        engine = {
            "host": "127.0.0.1",
            "game_port": 47594,
            "http_port": 3080,
            "label": "Engine B",
            "profile": revision_config["profile"],
            "pristine": root / "engine-pristine",
            "run": root / "engine-run",
        }
    elif job == "quest":
        engine = {
            "host": "127.0.0.1",
            "game_port": 44694,
            "http_port": 1180,
            "label": "Engine Q",
            "profile": "local-289q" if revision == "289" else revision_config["profile"],
            "pristine": root / "engine-q-pristine",
            "run": root / "engine-q-run",
        }
    else:
        engine = {
            "host": "127.0.0.1",
            "game_port": 44594,
            "http_port": 1080,
            "label": "Engine A",
            "profile": revision_config["profile"],
            "pristine": root / "engine-pristine",
            "run": root / "engine-run",
        }
    quest = job == "quest"
    platform_suffix = "-mac" if mac and not windows else ""
    return {
        **engine,
        "run_suffix": revision_config["run_suffix"] + platform_suffix + ("-quest" if quest else ""),
        "name_prefix": ("wq" if windows else "nq") if quest else ("nw" if windows else "nt"),
        "panel_name_prefix": ("wqp" if windows else "nqp") if quest else "np",
        "tick_ms": 300 if quest and not windows and revision == "289" else None,
    }


# The nightly job controls which catalog cells run. Quest cells need a separate
# Engine Q because `::speed` changes the whole world.
JOB = os.environ.get("NIGHTLY_JOB", "main")
if JOB not in ("main", "quest"):
    raise SystemExit(f"NIGHTLY_JOB must be main or quest, got {JOB!r}")
REVISION = os.environ.get("NIGHTLY_REVISION", "289")
try:
    DEFAULTS = revision_defaults(REVISION, IS_WINDOWS)
    JOB_DEFAULTS = job_defaults(JOB, IS_WINDOWS, REVISION, ROOT, IS_MAC)
except ValueError as error:
    raise SystemExit(f"NIGHTLY_REVISION/NIGHTLY_JOB: {error}") from error
PROFILE = os.environ.get("NIGHTLY_PROFILE", JOB_DEFAULTS["profile"])
UNPACK_DIR = DEFAULTS["unpack_dir"]


def load_timezone() -> ZoneInfo | None:
    """America/New_York. Windows CPython ships no tz database (no `tzdata`
    package in the nightly venv), so there, unless NIGHTLY_TZ is set, the
    host's own clock zone is used; the nightly host is set to Eastern time."""
    try:
        return ZoneInfo(os.environ.get("NIGHTLY_TZ", "America/New_York"))
    except ZoneInfoNotFoundError:
        if IS_WINDOWS and "NIGHTLY_TZ" not in os.environ:
            return None
        raise


TIMEZONE = load_timezone()
NAME_PREFIX = os.environ.get("NIGHTLY_NAME_PREFIX", JOB_DEFAULTS["name_prefix"])
PANEL_NAME_PREFIX = os.environ.get("NIGHTLY_PANEL_NAME_PREFIX", JOB_DEFAULTS["panel_name_prefix"])
KEEP_DAYS = int(os.environ.get("NIGHTLY_KEEP_DAYS", "14"))
# Every cell enforces its own scenario deadline inside the frontend; this outer
# cap only stops a process that never reaches a terminal state.
CELL_CAP_S = int(os.environ.get("NIGHTLY_CELL_CAP_S", "3600"))
# Two cells need more than the Windows host's 1200 s outer cap, and a cell's cap
# must exceed its own scenario deadline, or the runner kills it before it can
# report PASS or FAIL. jive_kbd: scenario deadline 2700 s, proven wall 2543.0 s
# (2026-10-21, Linux). quester_queue: QUESTER_QUEUE_DEADLINE_S below plus the
# live test's 15 s margin (crates/host-play/tests/quester_queue_live.rs).
QUESTER_QUEUE_DEADLINE_S = 7200  # crates/scenario/src/scenarios/quester.rs QUEUE_DEADLINE
CELL_CAPS_DEFAULT_S = {"jive_kbd": 3600, "quester_queue": 7500}


def parse_cell_caps(text: str, defaults: dict) -> dict:
    """Parse a `cell=seconds,cell=seconds` override over the default caps."""
    caps = dict(defaults)
    for entry in text.split(","):
        entry = entry.strip()
        if not entry:
            continue
        name, sep, seconds = entry.partition("=")
        if not sep or not name.strip():
            raise ValueError(f"cell cap must be cell=seconds, got {entry!r}")
        try:
            value = int(seconds)
        except ValueError:
            raise ValueError(f"cell cap for {name.strip()!r} is not a whole number: {seconds!r}") from None
        if value <= 0:
            raise ValueError(f"cell cap for {name.strip()!r} must be positive, got {value}")
        caps[name.strip()] = value
    return caps


try:
    CELL_CAPS_S = parse_cell_caps(os.environ.get("NIGHTLY_CELL_CAPS_S", ""), CELL_CAPS_DEFAULT_S)
except ValueError as error:
    raise SystemExit(f"NIGHTLY_CELL_CAPS_S: {error}") from error


def parse_latency_bands(text: str) -> list[int]:
    """Parse a `50,100,150` list of RTT bands in ms. Empty text: lane off.

    A band is a round-trip time. The proxy delays each direction by half
    of it. The 999 ms cap keeps the band digits within the account-prefix
    budget (`latency_prefix`).
    """
    bands: list[int] = []
    for entry in text.split(","):
        entry = entry.strip()
        if not entry:
            continue
        try:
            value = int(entry)
        except ValueError:
            raise ValueError(f"latency band is not a whole number of ms: {entry!r}") from None
        if not 1 <= value <= 999:
            raise ValueError(f"latency band must be between 1 and 999 ms, got {value}")
        if value in bands:
            raise ValueError(f"latency band listed twice: {value}")
        bands.append(value)
    return bands


try:
    LATENCY_BANDS = parse_latency_bands(os.environ.get("NIGHTLY_LATENCY_BANDS", ""))
except ValueError as error:
    raise SystemExit(f"NIGHTLY_LATENCY_BANDS: {error}") from error
LATENCY_BRANCH = os.environ.get("NIGHTLY_LATENCY_BRANCH", "dev")
LATENCY_CELLS_FILE = os.environ.get("NIGHTLY_LATENCY_CELLS_FILE", "cells-latency.conf")
LATENCY_PROXY = HERE / "latency_proxy.py"
# A started band cell whose measured median queue delay misses the
# configured one-way delay by more than this is rewritten UNAVAILABLE:
# the proxy, not the product, failed the band contract.
LATENCY_HEALTH_TOLERANCE_MS = 10.0
LATENCY_CLASS_ORDER = ["latency-defect", "proxy-unavailable", "also-fails-at-0",
                       "no-baseline", "unavailable", "not-run", "pass"]


def cell_cap_s(cell: str) -> int:
    """The outer cap for one cell: its own cap, else the night's cap."""
    return CELL_CAPS_S.get(cell, CELL_CAP_S)


EXE = ".exe" if IS_WINDOWS else ""
# Runs of one commit on two platforms and jobs must not collide on the archive.
RUN_SUFFIX = os.environ.get("NIGHTLY_RUN_SUFFIX", JOB_DEFAULTS["run_suffix"])
# "local": a private engine copy this runner starts and stops (malbec).
# "remote": an engine that is already running; never started, stopped or changed.
ENGINE_MODE = os.environ.get("NIGHTLY_ENGINE", "remote" if IS_WINDOWS or IS_MAC else "local")
ENGINE_SCRIPT_REVISION = os.environ.get(
    "NIGHTLY_ENGINE_SCRIPT_REVISION", f"{REVISION}q" if JOB == "quest" and not IS_WINDOWS else REVISION)
ENGINE_HOST = os.environ.get("NIGHTLY_ENGINE_HOST", JOB_DEFAULTS["host"])
GAME_PORT = int(os.environ.get("NIGHTLY_GAME_PORT", str(JOB_DEFAULTS["game_port"])))
HTTP_PORT = int(os.environ.get("NIGHTLY_HTTP_PORT", str(JOB_DEFAULTS["http_port"])))


def parse_engine_slots(raw: str, default_host: str = "127.0.0.1") -> list[tuple[str, int, int]]:
    """Parse comma-separated `game_port:http_port` or `host:game_port:http_port` slots."""
    text = raw.strip()
    if not text:
        return []
    slots: list[tuple[str, int, int]] = []
    seen: set[tuple[str, int, int]] = set()
    for item in text.split(","):
        token = item.strip()
        if not token:
            raise ValueError(f"empty engine slot entry in {raw!r}")
        parts = token.split(":")
        if len(parts) == 2:
            host, game_raw, http_raw = default_host, parts[0].strip(), parts[1].strip()
        elif len(parts) == 3:
            host, game_raw, http_raw = parts[0].strip(), parts[1].strip(), parts[2].strip()
        else:
            raise ValueError(f"invalid engine slot {token!r}; expected game:http or host:game:http")
        if not host:
            raise ValueError(f"empty host in engine slot {token!r}")
        try:
            game_p = int(game_raw)
            http_p = int(http_raw)
        except ValueError as error:
            raise ValueError(f"non-integer port in engine slot {token!r}") from error
        if not (1 <= game_p <= 65535 and 1 <= http_p <= 65535):
            raise ValueError(f"port out of range in engine slot {token!r}")
        slot = (host, game_p, http_p)
        if slot in seen:
            raise ValueError(f"duplicate engine slot {token!r}")
        seen.add(slot)
        slots.append(slot)
    return slots


ENGINE_SLOTS: list[tuple[str, int, int]] = parse_engine_slots(
    os.environ.get("NIGHTLY_ENGINE_SLOTS", ""), ENGINE_HOST
)
# The 289 engine's 40-byte /crc identity (ENGINE.md); empty skips the comparison.
ENGINE_CRC_SHA256 = os.environ.get("NIGHTLY_ENGINE_CRC_SHA256", DEFAULTS["engine_crc_sha256"])
ENGINE_LABEL = os.environ.get("NIGHTLY_ENGINE_LABEL", JOB_DEFAULTS["label"])
# Engine and content commits named by the dispatcher, for a copy without its own Git metadata
# (JSON: {"engine": <40 hex>, "content": <40 hex>}). Local git identity takes precedence.
ENGINE_COMMITS_RAW = os.environ.get("NIGHTLY_ENGINE_COMMITS", "")
# Fresh exact-commit clone per run from local bare mirrors (Windows) into the
# branch's one stable tree path, instead of one reused checkout per branch
# (malbec). The stable path means Cargo overwrites last night's artefacts
# instead of adding a new set for every new source path.
FRESH_TREES = env_flag("NIGHTLY_FRESH_TREES", IS_WINDOWS)
# Disk guard: a Cargo target directory bigger than the cap is removed before
# the lanes and before the build, and the night is UNAVAILABLE when the drive
# still has less free space than the floor after that. 0 turns a check off.
# The Linux VM's disk is 100 GB in total and its tree path is already stable,
# so both checks are off there unless the variables are set.
TARGET_CAP_GB = int(os.environ.get("NIGHTLY_TARGET_CAP_GB", "40" if IS_WINDOWS else "0"))
MIN_FREE_GB = int(os.environ.get("NIGHTLY_MIN_FREE_GB", "100" if IS_WINDOWS else "0"))
# The BotTest console session is required for the GPU and the panel windows.
REQUIRE_CONSOLE = env_flag("NIGHTLY_REQUIRE_CONSOLE", IS_WINDOWS)
STEPS = [s for s in os.environ.get("NIGHTLY_STEPS", "lanes,panel,tui" if IS_WINDOWS else "tui").split(",") if s]

CUTOFF_AT: dt.datetime | None = None
_CUTOFF_RAW = os.environ.get("NIGHTLY_CUTOFF_AT")
if _CUTOFF_RAW:
    try:
        CUTOFF_AT = dt.datetime.fromisoformat(_CUTOFF_RAW)
    except ValueError as error:
        raise SystemExit(f"NIGHTLY_CUTOFF_AT must be an ISO-8601 timestamp: {error}") from error
    if CUTOFF_AT.tzinfo is None:
        raise SystemExit("NIGHTLY_CUTOFF_AT must include a timezone")
STEP_DEADLINE_S = {
    "lanes": int(os.environ.get("NIGHTLY_LANES_DEADLINE_S", "10800")),
    "build": int(os.environ.get("NIGHTLY_BUILD_DEADLINE_S", "5400")),
    "panel": int(os.environ.get("NIGHTLY_PANEL_DEADLINE_S", "12600")),
    "tui": int(os.environ.get("NIGHTLY_TUI_DEADLINE_S", "21600")),
    "latency": int(os.environ.get("NIGHTLY_LATENCY_DEADLINE_S", "3600")),
}
# Optional whole-run limit. A value of 0 leaves the per-step deadlines in control.
RUN_DEADLINE_S = int(os.environ.get("NIGHTLY_RUN_DEADLINE_S", "0"))
_run_deadline = float("inf")


def step_deadline(name: str, start: float) -> float:
    return min(start + STEP_DEADLINE_S[name], _run_deadline)


def deadline_text(name: str) -> str:
    night = f", night {RUN_DEADLINE_S} s" if RUN_DEADLINE_S else ""
    return f"deadline (step {name} {STEP_DEADLINE_S[name]} s{night})"


PANEL_PARALLEL = int(os.environ.get("NIGHTLY_PANEL_PARALLEL", "3"))
# Cells whose name matches draw with the GPU renderer; every other cell gets BOT_CPU=1.
GPU_CELLS = re.compile(os.environ.get("NIGHTLY_GPU_CELLS", "^render_" if IS_WINDOWS else "(?!)"))
NIGHT_START = os.environ.get("NIGHTLY_START", "23:00")
ENGINE_PRISTINE = Path(os.environ.get("NIGHTLY_ENGINE_PRISTINE", str(JOB_DEFAULTS["pristine"])))
ENGINE_RUN = Path(os.environ.get("NIGHTLY_ENGINE_RUN", str(JOB_DEFAULTS["run"])))
CATALOG = Path(os.environ.get("NIGHTLY_CATALOG", str(ROOT / "rs2b0t")))
NAV_SNAPSHOT = Path(os.environ.get("NIGHTLY_NAV_SNAPSHOT", str(ROOT / "nav-snapshot")))
NAV_FIXTURE = Path(os.environ.get(
    "NIGHTLY_NAV_FIXTURE",
    str(ROOT / "fixtures" / "274bot-289-v19.navpack"),
))
# The old inspection capture the host-play route-inspect test compares
# against. The test's built-in default path exists only on merlot, so each
# other host keeps a copy with its read-only fixtures.
INSPECT_BASELINE = Path(os.environ.get(
    "NIGHTLY_INSPECT_BASELINE",
    str(ROOT / "fixtures" / "inspect.fb"),
))
RUNS_ROOT_OVERRIDE = os.environ.get("NIGHTLY_RUNS_ROOT")
def runs_root() -> Path:
    return Path(RUNS_ROOT_OVERRIDE) if RUNS_ROOT_OVERRIDE else ROOT / "runs"
QUIET_LOCK = Path(os.environ["NIGHTLY_QUIET_LOCK"]) if os.environ.get("NIGHTLY_QUIET_LOCK") else None
ISOHOME = os.environ.get("NIGHTLY_ISOHOME")
CATALOG_RS = Path("crates/scenario/src/catalog.rs")
RECEIPT_START = re.compile(r'\{"(?:scenario|format)":"')
ANSI = re.compile(r"\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\)|[()][0-9A-Za-z]|[=>78DEHMc])")
FAILURE_HINT = re.compile(r"(FAIL|panicked|error|Error|refus|timed out|deadline)")
PAIR_GATE_REFUSAL = "only qualifies under the pair core gate"
TEST_FAILED = re.compile(r"^test (\S+) \.\.\. FAILED\s*$", re.M)
TEST_RESULT = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", re.M)
# Lane features shared with the Windows platform gate (gate.ps1).
GATE_FEATURES = "host-play/live-harness,host-play/test-support,script/path-schema"
WINDOWS_SYSTEM_ENV = (
    "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "PATHEXT", "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE", "PROCESSOR_IDENTIFIER", "PROCESSOR_LEVEL", "PROCESSOR_REVISION", "OS",
    "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)", "COMMONPROGRAMW6432", "PUBLIC", "DRIVERDATA", "USERNAME", "USERDOMAIN",
    "COMPUTERNAME", "ALLUSERSPROFILE", "PSMODULEPATH",
)
CREATE_NO_WINDOW = 0x08000000
CREATE_NEW_PROCESS_GROUP = 0x00000200

_stop = threading.Event()
_quiet_lock_reason: str | None = None


class QuietLockError(RuntimeError):
    """A MAC-QUIET lock stopped non-cell work before it could overlap a measurement."""


def note_quiet_lock() -> str | None:
    global _quiet_lock_reason
    if QUIET_LOCK is not None and QUIET_LOCK.exists() and _quiet_lock_reason is None:
        _quiet_lock_reason = f"MAC-QUIET.lock appeared at {QUIET_LOCK}"
        log(f"{_quiet_lock_reason}; no new cells will start and active cells will stop")
    return _quiet_lock_reason


def select_job_cells(cells: list[str], only: list[str] | None, job: str) -> list[str]:
    """Select the job's quest or non-quest cells without changing catalog order."""
    if job not in ("main", "quest"):
        raise ValueError(f"nightly job must be main or quest, got {job!r}")
    selected = cells if only is None else [cell for cell in cells if cell in only]
    quest_job = job == "quest"
    return [cell for cell in selected if cell.startswith("quester_") == quest_job]


def isolated_command(cmd: list[str]) -> list[str]:
    """Run Cargo and frontend commands through the configured isolated-HOME wrapper."""
    if ISOHOME:
        return [ISOHOME, *cmd]
    return cmd
_children: dict[int, Callable[[], None]] = {}
_children_lock = threading.Lock()


def log(message: str) -> None:
    print(f"{now().isoformat(timespec='seconds')} {message}", flush=True)


def now() -> dt.datetime:
    return dt.datetime.now(TIMEZONE) if TIMEZONE else dt.datetime.now().astimezone()

def cutoff_reached(moment: dt.datetime | None = None) -> bool:
    """Whether the configured local wall-clock cutoff has passed."""
    if CUTOFF_AT is None:
        return False
    current = moment or now()
    return current.astimezone(CUTOFF_AT.tzinfo) >= CUTOFF_AT


def now_iso() -> str:
    return now().isoformat(timespec="seconds")


def rtext(path: Path) -> str:
    return path.read_text(encoding="utf-8", errors="replace")


def wtext(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")


def platform_id() -> dict:
    os_name = platform.system().lower()
    machine = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine())
    pretty = os_name
    os_release = Path("/etc/os-release")
    if IS_WINDOWS:
        pretty = f"Windows {platform.release()} ({platform.version()})"
    elif os_release.is_file():
        for line in os_release.read_text().splitlines():
            if line.startswith("PRETTY_NAME="):
                pretty = line.split("=", 1)[1].strip('"')
    return {
        "platform": f"{os_name}-{machine}",
        "os": pretty,
        "host": platform.node(),
    }


def kill_tree(pid: int, proc: subprocess.Popen | None = None) -> None:
    """Stop a recorded child and everything it started (POSIX: its process group)."""
    if IS_WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, check=False)
        return
    try:
        os.killpg(pid, signal.SIGTERM)
        try:
            if proc is not None:
                proc.wait(15)
        except subprocess.TimeoutExpired:
            os.killpg(pid, signal.SIGKILL)
            proc.wait()
    except ProcessLookupError:
        pass



def _signal_recorded_group(pid: int, sig: int, proc: subprocess.Popen | None) -> bool:
    """Signal a recorded child group, returning false if the group is absent."""
    try:
        os.killpg(pid, sig)
    except ProcessLookupError:
        return False
    except PermissionError as error:
        # macOS kill(2) can return EPERM if any group member cannot be signaled.
        if error.errno != errno.EPERM or proc is None or proc.poll() is None:
            raise
        log(f"killpg({pid}) returned EPERM after the recorded child exited: {error}")
    return True


def stop_cell_process(pid: int, proc: subprocess.Popen | None = None) -> None:
    """Stop only a recorded live-cell process group after MAC-QUIET appears."""
    with _children_lock:
        recorded = pid in _children
    if not recorded:
        return
    if IS_WINDOWS:
        kill_tree(pid, proc)
        return
    if not _signal_recorded_group(pid, signal.SIGTERM, proc):
        return
    if proc is not None:
        try:
            proc.wait(timeout=1)
        except subprocess.TimeoutExpired:
            pass
    _signal_recorded_group(pid, signal.SIGKILL, proc)
    if proc is not None:
        proc.wait()


def popen_group(cmd: list[str], **kwargs) -> subprocess.Popen:
    """Start a child in its own process group so kill_tree reaches its descendants."""
    if IS_WINDOWS:
        kwargs["creationflags"] = kwargs.get("creationflags", 0) | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
    else:
        kwargs["start_new_session"] = True
    return subprocess.Popen(cmd, **kwargs)


def track(pid: int, kill: Callable[[], None]) -> None:
    with _children_lock:
        _children[pid] = kill


def untrack(pid: int) -> None:
    with _children_lock:
        _children.pop(pid, None)


def run(cmd: list[str], *, cwd: Path | None = None, env: dict | None = None,
        log_to: Path | None = None, check: bool = True, timeout: float | None = None,
        quiet_sensitive: bool = True) -> subprocess.CompletedProcess:
    """Run a command; stop non-cell work if a Mac timing lock appears."""
    if cmd and Path(cmd[0]).name == "cargo":
        cmd = isolated_command(cmd)
    if log_to is None:
        return subprocess.run(cmd, cwd=cwd, env=env, check=check, text=True, encoding="utf-8",
                              errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              timeout=timeout)
    if quiet_sensitive and note_quiet_lock():
        raise QuietLockError(_quiet_lock_reason)
    with log_to.open("a", encoding="utf-8") as out:
        out.write(f"$ {' '.join(cmd)}\n")
        out.flush()
        proc = popen_group(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=out,
                           stderr=subprocess.STDOUT)
        track(proc.pid, lambda: kill_tree(proc.pid, proc))
        started = time.monotonic()
        try:
            while True:
                wait_s = 5.0 if timeout is None else min(5.0, timeout - (time.monotonic() - started))
                if wait_s <= 0:
                    kill_tree(proc.pid, proc)
                    proc.wait()
                    raise subprocess.TimeoutExpired(cmd, timeout)
                try:
                    proc.wait(timeout=wait_s)
                    break
                except subprocess.TimeoutExpired:
                    if quiet_sensitive and note_quiet_lock():
                        kill_tree(proc.pid, proc)
                        proc.wait()
                        raise QuietLockError(_quiet_lock_reason)
                    if timeout is not None and time.monotonic() - started >= timeout:
                        kill_tree(proc.pid, proc)
                        proc.wait()
                        raise subprocess.TimeoutExpired(cmd, timeout)
        finally:
            untrack(proc.pid)
    if check and proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, cmd)
    return subprocess.CompletedProcess(cmd, proc.returncode)


def git_cmd(*args: str) -> list[str]:
    # Anonymous only: never consult or store credentials.
    return ["git", "-c", "credential.helper=", *args]


def git_env() -> dict:
    return dict(os.environ, GIT_TERMINAL_PROMPT="0", GCM_INTERACTIVE="never")


# A Windows stat result has this bit in `st_file_attributes` for a junction,
# a directory symlink or any other reparse point.
_REPARSE_POINT = stat.FILE_ATTRIBUTE_REPARSE_POINT


def _kind(info: os.stat_result, link: bool) -> str:
    """"link", "dir" or "file" for one `lstat` result.

    `link` is the caller's symlink and junction check. A directory with the
    Windows reparse-point bit is a link too. The disk code never walks into
    a link, never measures what it points to and never changes its
    permissions. It removes the link itself.
    """
    if link or stat.S_ISLNK(info.st_mode):
        return "link"
    if stat.S_ISDIR(info.st_mode):
        if getattr(info, "st_file_attributes", 0) & _REPARSE_POINT:
            return "link"
        return "dir"
    return "file"


def _path_kind(path: Path) -> tuple[str, os.stat_result]:
    isjunction = getattr(os.path, "isjunction", None)
    info = os.lstat(path)
    return _kind(info, os.path.islink(path) or bool(isjunction and isjunction(path))), info


def _entry_kind(entry: os.DirEntry) -> tuple[str, os.stat_result]:
    is_junction = getattr(entry, "is_junction", None)
    info = entry.stat(follow_symlinks=False)
    return _kind(info, entry.is_symlink() or bool(is_junction and is_junction())), info


def _walk(top: Path, top_info: os.stat_result, *, prepare: Callable[[Path], None] | None = None,
          onerror: Callable[[OSError], None] | None = None
          ) -> Iterator[tuple[Path, str, os.stat_result]]:
    """Yield each entry under the real directory `top`, then `top` itself.

    This is the one traversal that `dir_size` and `rmtree` share. Each item
    is `(path, kind, lstat result)`, with kind "link", "dir" or "file" (see
    `_kind`). A directory comes after everything in it, so the caller can
    remove each item when it arrives. The walk goes only into real
    directories. A symlink or a junction comes out as one "link" item and
    the walk never goes into it, so every item is inside `top`.

    `prepare(folder)` runs on each real directory before the walk lists it.
    An error from `prepare`, from a listing or from an `lstat` goes to
    `onerror`, and the walk continues without that part. With no `onerror`
    the error is raised. An entry that is gone before the walk reaches it
    is skipped.
    """
    def listing(folder: Path) -> Iterator[os.DirEntry]:
        try:
            if prepare is not None:
                prepare(folder)
            with os.scandir(folder) as entries:
                return iter(list(entries))
        except FileNotFoundError:
            return iter(())
        except OSError as error:
            if onerror is None:
                raise
            onerror(error)
            return iter(())

    # An explicit stack, so a deep tree cannot raise RecursionError.
    stack = [(top, top_info, listing(top))]
    while stack:
        folder, info, entries = stack[-1]
        entry = next(entries, None)
        if entry is None:
            stack.pop()
            yield folder, "dir", info
            continue
        path = Path(entry.path)
        try:
            kind, child_info = _entry_kind(entry)
        except FileNotFoundError:
            continue
        except OSError as error:
            if onerror is None:
                raise
            onerror(error)
            continue
        if kind == "dir":
            stack.append((path, child_info, listing(path)))
        else:
            yield path, kind, child_info


def _add_permissions(path: Path, bits: int) -> None:
    """Add `bits` to the mode of one real file or directory.

    `lstat` decides what `path` is. A link is refused, so a fix never goes
    through a symlink or a junction to the thing that it points to. The
    callers pass only `rmtree`'s own path or paths that `_walk` reached, so
    every fix is inside the tree that is being removed. Bits are only
    added, never taken away.
    """
    kind, info = _path_kind(path)
    if kind == "link":
        raise OSError(f"refusing to change permissions through a link: {path}")
    mode = stat.S_IMODE(info.st_mode)
    if mode & bits == bits:
        return
    if os.chmod in os.supports_follow_symlinks:
        os.chmod(path, mode | bits, follow_symlinks=False)
    else:
        os.chmod(path, mode | bits)


def _make_listable(folder: Path) -> None:
    # Owner read, write and search: list the folder and remove its entries.
    _add_permissions(folder, stat.S_IRWXU)


def _remove_link(path: Path, info: os.stat_result) -> None:
    """Remove a symlink or a junction itself, never the thing it points to."""
    if stat.S_ISDIR(info.st_mode):
        # A Windows junction or another directory reparse point. rmdir
        # removes only the link. It never removes the contents of a folder.
        os.rmdir(path)
    else:
        os.unlink(path)


def _remove_file(path: Path) -> None:
    try:
        os.unlink(path)
    except FileNotFoundError:
        return
    except OSError:
        # Windows refuses to unlink a read-only file (git's object files).
        # Add owner write and try once more.
        _add_permissions(path, stat.S_IWRITE)
        os.unlink(path)


def rmtree(path: Path) -> None:
    """Remove a file, a link or a directory tree.

    The removal uses `_walk`, so it never goes into a symlink or a junction,
    at the top or nested. Each link is removed as a link, and nothing
    outside `path` is changed or removed. Each real directory gets owner
    read, write and search before the walk lists it. A file that cannot be
    unlinked gets owner write and one more try. The removal continues past
    a failure and removes what it can. Raise one OSError when any part
    could not be removed. Return only when `path` no longer exists.
    """
    try:
        kind, info = _path_kind(path)
    except FileNotFoundError:
        return
    failures: list[OSError] = []
    if kind == "dir":
        items = _walk(path, info, prepare=_make_listable, onerror=failures.append)
    else:
        items = iter([(path, kind, info)])
    for item, item_kind, item_info in items:
        try:
            if item_kind == "link":
                _remove_link(item, item_info)
            elif item_kind == "file":
                _remove_file(item)
            else:
                os.rmdir(item)
        except FileNotFoundError:
            pass
        except OSError as error:
            failures.append(error)
    if failures:
        raise OSError(f"could not remove {path}: {failures[0]}")
    if os.path.lexists(path):
        raise OSError(f"could not remove {path}: the path still exists")


def read_list(path: Path) -> list[str]:
    rows = []
    for line in rtext(path).splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            rows.append(line)
    return rows


def cells_file_path(arg: Path | None, env: str | None) -> Path | None:
    """The cells file named by `--cells-file` or NIGHTLY_CELLS_FILE, if any.

    A relative path is read beside this script, so a guest's settings file
    can name a committed list (`cells-274.conf`) without a guest path.
    """
    raw = arg if arg is not None else (Path(env) if env else None)
    if raw is None:
        return None
    return raw if raw.is_absolute() else HERE / raw


def read_skips(path: Path) -> dict[str, str]:
    skips = {}
    for row in read_list(path):
        name, _, reason = row.partition(" ") if " " in row else row.partition("\t")
        skips[name.strip()] = reason.strip() or "listed in skip.conf"
    return skips


def slug(branch: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]", "-", branch)


def catalog_cells(tree: Path) -> list[str]:
    """Scenario names from the checked-out catalog's registries, in order."""
    text = rtext(tree / CATALOG_RS)
    start = text.index("const REGISTRY: &[Entry] = &[")
    end = text.index("\n];", start)
    block = text[start:end]
    names = re.findall(r'Entry::(?:new|fallible)\(\s*"([A-Za-z0-9_]+)"', block)
    entries = len(re.findall(r"Entry::(?:new|fallible)\(", block))
    if not names or len(names) != entries:
        raise RuntimeError(
            f"{CATALOG_RS}: parsed {len(names)} names from {entries} REGISTRY entries; "
            "the registry format changed, update catalog_cells()")

    file_start = text.find("const FILE_REGISTRY: &[FileEntry] = &[")
    if file_start >= 0:
        file_end = text.index("\n];", file_start)
        file_block = text[file_start:file_end]
        file_names = re.findall(
            r'FileEntry\s*\{\s*name\s*:\s*"([A-Za-z0-9_]+)"', file_block)
        file_entries = len(re.findall(r"FileEntry\s*\{", file_block))
        if len(file_names) != file_entries:
            raise RuntimeError(
                f"{CATALOG_RS}: parsed {len(file_names)} names from "
                f"{file_entries} FILE_REGISTRY entries; the registry format changed, "
                "update catalog_cells()")
        seen = set(names)
        for name in file_names:
            if name not in seen:
                names.append(name)
                seen.add(name)
    return names


# ------------------------------------------------- branch list and self-update
#
# At the start of a night the runner takes its branch list from GitHub: it
# fetches origin and reads tools/nightly/branches.conf from origin/dev. The
# precedence stays: --branch, then NIGHTLY_BRANCHES, then the GitHub list. A
# failed fetch falls back to the local file and says so in every summary.
#
# The runner also updates its own checkout (tools/nightly/ under RUNNER_REPO)
# to origin/dev before a night and re-executes itself, after the candidate
# passes a self-check (py_compile of the runner files plus its own unit tests,
# about a minute at most). The update is opt-in: only NIGHTLY_SELF_UPDATE=1
# (set on the runner machines) updates. Anything else, including unset, keeps
# the old code. Only the runner checkout is ever touched: every git command
# below runs with -C at `repo`, the candidate is extracted under a temporary
# directory, and the re-exec runs the same script path again.
BRANCHES_REF = "origin/dev"
BRANCHES_REL = "tools/nightly/branches.conf"
SELF_UPDATE_ENV = "NIGHTLY_SELF_UPDATE"
SELF_UPDATE_DONE_ENV = "NIGHTLY_SELF_UPDATE_DONE"
SELF_UPDATE_FROM_ENV = "NIGHTLY_SELF_UPDATE_FROM"
RUNNER_COMMIT_ENV = "NIGHTLY_RUNNER_COMMIT"
SELF_UPDATE_INFO_ENV = "NIGHTLY_SELF_UPDATE_INFO"
# Set in the self-check subprocess: the updater's own tests skip when it is
# present, so a check never re-tests the updater recursively.
SELF_CHECK_ACTIVE_ENV = "NIGHTLY_SELF_CHECK_ACTIVE"
# The self-check runs the candidate's full test file.
# Linux and macOS finish in about a minute. Windows gets five minutes.
# A slower or hung check keeps the old code instead of the night.
SELF_UPDATE_TIMEOUT_S = 300 if IS_WINDOWS else 55
FETCH_TIMEOUT_S = 120
RUNNER_PY_FILES = ("run_nightly.py", "nightly-mac-guest.py", "latency_proxy.py")
SELF_TEST_FILE = "test_run_nightly.py"


def self_update_enabled() -> bool:
    """NIGHTLY_SELF_UPDATE=1 opts in. Off by default: the update force-checks
    out origin/dev in the runner checkout, so a hand run from a developer
    checkout must never update unless the runner machines opted in."""
    return os.environ.get(SELF_UPDATE_ENV, "0") in ("1", "true", "yes")


def reexec(executable: str, args: list[str], env: dict) -> None:
    """Replace this process with the updated runner.

    On Windows os.execvpe starts a child and the waiting parent exits 0 at
    once, so Task Scheduler would record success whatever the night did;
    there the child runs to the end and its exit code becomes ours.
    """
    if os.name == "nt":
        sys.exit(subprocess.run(args, env=env).returncode)
    os.execvpe(executable, args, env)


def runner_head(repo: Path) -> str:
    """The runner checkout's HEAD, or "unknown" when it cannot be read."""
    try:
        return run(git_cmd("-C", str(repo), "rev-parse", "HEAD"), env=git_env()).stdout.strip()
    except (subprocess.SubprocessError, OSError):
        return "unknown"


def fetch_branch_tip(repo: Path, timeout: float | None = FETCH_TIMEOUT_S) -> str:
    """Fetch origin's dev into the runner checkout; return the tip SHA."""
    run(git_cmd("-C", str(repo), "fetch", "--prune", "origin",
                f"+refs/heads/dev:refs/remotes/{BRANCHES_REF}"),
        env=git_env(), timeout=timeout)
    return run(git_cmd("-C", str(repo), "rev-parse", BRANCHES_REF), env=git_env()).stdout.strip()


def parse_branch_lines(text: str) -> list[str]:
    """One branch per line; `#` starts a comment, like read_list."""
    return [row for line in text.splitlines()
            if (row := line.split("#", 1)[0].strip())]


def read_remote_branches(repo: Path) -> tuple[list[str], str]:
    """The branch list from origin/dev: fetch, then show the file. Return the
    list and the tip SHA. Raise on a fetch failure or an empty list."""
    tip = fetch_branch_tip(repo)
    text = run(git_cmd("-C", str(repo), "show", f"{BRANCHES_REF}:{BRANCHES_REL}"),
               env=git_env()).stdout
    branches = parse_branch_lines(text)
    if not branches:
        raise RuntimeError(f"{BRANCHES_REL} on {BRANCHES_REF} names no branches")
    return branches, tip


def resolve_branch_list(requested: list[str] | None, repo: Path,
                        local_path: Path | None = None) -> tuple[list[str], dict]:
    """The night's branches and where they came from.

    Precedence: --branch, then NIGHTLY_BRANCHES, then the GitHub list on
    origin/dev. When the fetch fails, the local file is used and the note
    says so, so a night is never lost to a fetch failure.
    """
    if requested:
        return list(requested), {"source": "cli", "commit": "",
                                 "note": "from --branch"}
    env_branches = os.environ.get("NIGHTLY_BRANCHES", "").split()
    if env_branches:
        return env_branches, {"source": "env", "commit": "",
                              "note": "from NIGHTLY_BRANCHES"}
    local_path = local_path or HERE / "branches.conf"
    try:
        branches, tip = read_remote_branches(repo)
    except (subprocess.SubprocessError, OSError, RuntimeError) as error:
        branches = parse_branch_lines(rtext(local_path))
        head = runner_head(repo)
        return branches, {"source": "local", "commit": head,
                          "note": (f"fetch of {BRANCHES_REF} failed "
                                   f"({_short_line(error)}); using local {local_path.name}")}
    return branches, {"source": "github", "commit": tip,
                      "note": f"from {BRANCHES_REF} at {tip}"}


def extract_runner_candidate(repo: Path, dest: Path, ref: str = BRANCHES_REF) -> None:
    """Materialize origin/dev's tools/nightly/ under `dest` for the self-check.
    The runner checkout itself is never touched here."""
    names = run(git_cmd("-C", str(repo), "ls-tree", "-r", "--name-only", ref, "tools/nightly"),
                env=git_env()).stdout.split()
    for name in names:
        parts = Path(name).parts
        if not name.startswith("tools/nightly/") or ".." in parts or Path(name).is_absolute():
            raise RuntimeError(f"refusing to extract unsafe path from {ref}: {name!r}")
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        data = subprocess.run(git_cmd("-C", str(repo), "show", f"{ref}:{name}"),
                              env=git_env(), check=True, stdout=subprocess.PIPE).stdout
        target.write_bytes(data)


def self_check_candidate(candidate: Path, test_file: str = SELF_TEST_FILE,
                         timeout: float = SELF_UPDATE_TIMEOUT_S) -> tuple[bool, str]:
    """py_compile the candidate runner files, then run its own unit tests.
    Return (True, detail) or (False, reason)."""
    nightly_dir = candidate / "tools" / "nightly"
    sources = sorted(str(path) for name in RUNNER_PY_FILES if (path := nightly_dir / name).is_file())
    if not sources:
        return False, "candidate has no runner files"
    compiled = subprocess.run([sys.executable, "-m", "py_compile", *sources],
                              capture_output=True, text=True)
    if compiled.returncode:
        reason = (compiled.stderr or compiled.stdout).strip().splitlines()
        return False, f"py_compile failed: {reason[-1][:300] if reason else 'unknown error'}"
    test_path = nightly_dir / test_file
    if not test_path.is_file():
        return False, f"candidate has no {test_file}"
    # The candidate's tests judge its code, not this host's service
    # settings: NIGHTLY_* values from the unit's environment (latency
    # bands, a cells file, the 274 revision) change what the runner
    # constants and run_branch do at import and would fail tests that
    # assume the defaults. Run the tests with the defaults, plus only
    # the two variables the check itself sets.
    env = {key: value for key, value in os.environ.items() if not key.startswith("NIGHTLY_")}
    env.update(NIGHTLY_ROOT=str(candidate / "self-check-root"),
               NIGHTLY_SELF_CHECK_ACTIVE="1")
    proc = popen_group([sys.executable, "-B", str(test_path)], cwd=str(candidate),
                       env=env, stdin=subprocess.DEVNULL,
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    track(proc.pid, lambda: kill_tree(proc.pid, proc))
    try:
        try:
            stdout, stderr = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            kill_tree(proc.pid, proc)
            try:
                stdout, stderr = proc.communicate(timeout=15)
            except subprocess.TimeoutExpired:
                try:
                    kill_tree(proc.pid, proc)
                finally:
                    try:
                        if proc.stdout is not None:
                            proc.stdout.close()
                        if proc.stderr is not None:
                            proc.stderr.close()
                    finally:
                        try:
                            proc.wait(timeout=5)
                        except Exception:
                            pass
                return False, f"{test_file} did not finish within {timeout} s"
            return False, f"{test_file} did not finish within {timeout} s"
    finally:
        untrack(proc.pid)
    if proc.returncode:
        tail = (stderr or stdout).strip().splitlines()
        summary_line = tail[-1][:300] if tail else "unknown error"
        # Name the failing tests ("FAIL: test_x (module.Class)"), not
        # only unittest's count line: this detail is all the summary
        # keeps, and a count alone cannot be diagnosed after the fact.
        failing = [line.split(":", 1)[1].split(" (", 1)[0].strip()[:120]
                   for line in tail if line.startswith(("FAIL:", "ERROR:"))]
        if failing:
            return False, f"{test_file} failed: {', '.join(failing[:3])} ({summary_line})"
        return False, f"{test_file} failed: {summary_line}"
    return True, f"py_compile ok; {test_file} passed"


def maybe_self_update(repo: Path, script: Path, argv: list[str] | None = None,
                      _exec: Callable = reexec) -> dict | None:
    """Update the runner checkout to origin/dev and re-execute, after the
    candidate passes its self-check. Return the summary info, or None when
    this process re-executes (the new process reports status "updated"). Only
    the runner checkout (`git -C repo`) is ever touched."""
    head = runner_head(repo)
    if not self_update_enabled():
        return {"status": "disabled", "from": head, "to": head,
                "detail": f"{SELF_UPDATE_ENV} is not 1; running {head}"}
    if os.environ.get(SELF_UPDATE_DONE_ENV):
        previous = os.environ.get(SELF_UPDATE_FROM_ENV, "")
        detail = f"re-executed after self-update to {head}"
        if previous:
            detail += f" (was {previous})"
        return {"status": "updated", "from": previous or head, "to": head, "detail": detail}
    try:
        tip = fetch_branch_tip(repo)
    except (subprocess.SubprocessError, OSError) as error:
        return {"status": "fetch-failed", "from": head, "to": head,
                "detail": f"fetch of {BRANCHES_REF} failed ({_short_line(error)}); running {head}"}
    if tip == head:
        return {"status": "current", "from": head, "to": tip,
                "detail": f"already at {BRANCHES_REF} {tip}"}
    with tempfile.TemporaryDirectory(prefix="nightly-self-update-") as tmp:
        candidate = Path(tmp) / "candidate"
        try:
            extract_runner_candidate(repo, candidate)
        except (subprocess.SubprocessError, OSError, RuntimeError) as error:
            return {"status": "extract-failed", "from": head, "to": tip,
                    "detail": (f"could not extract {BRANCHES_REF} {tip} "
                               f"({_short_line(error)}); running {head}")}
        ok, check_detail = self_check_candidate(candidate)
    if not ok:
        return {"status": "check-failed", "from": head, "to": tip,
                "detail": f"candidate {BRANCHES_REF} {tip} failed the self-check "
                          f"({check_detail}); running {head}"}
    run(git_cmd("-C", str(repo), "checkout", "--force", "--detach", BRANCHES_REF),
        env=git_env())
    env = dict(os.environ, **{SELF_UPDATE_DONE_ENV: "1", SELF_UPDATE_FROM_ENV: head})
    _exec(sys.executable, [sys.executable, str(script),
                           *(argv if argv is not None else sys.argv[1:])], env)
    return None


def supplied_self_update_info(default: dict) -> dict:
    raw = os.environ.get(SELF_UPDATE_INFO_ENV)
    if raw is None:
        return default
    try:
        supplied = json.loads(raw)
    except (TypeError, ValueError):
        supplied = None
    fields = ("status", "from", "to", "detail")
    if not isinstance(supplied, dict) or any(
            not isinstance(supplied.get(field), str) for field in fields):
        return {"status": "unknown", "from": "unknown", "to": "unknown",
                "detail": "invalid controller self-update metadata"}
    return {field: supplied[field] for field in fields}


def branch_list_text(info: dict) -> str:
    """The one `summary.md` line for a resolve_branch_list info dict."""
    source = info.get("source") or "unknown"
    if source == "github":
        return f"github {BRANCHES_REF} at {info.get('commit')}"
    if source == "local":
        return f"local branches.conf ({info.get('note')})"
    if source == "cli":
        return "command line (--branch)"
    if source == "env":
        return "NIGHTLY_BRANCHES"
    return str(source)


def self_update_text(info: dict) -> str:
    """The one `summary.md` line for a maybe_self_update info dict."""
    status = info.get("status") or "unknown"
    detail = info.get("detail") or ""
    if detail:
        return f"{status}: {detail}"
    return str(status)

# ---------------------------------------------------------------- disk guard

GB = 1024 ** 3


def fmt_gb(nbytes: int) -> str:
    return f"{nbytes / GB:.1f}"


def dir_size(path: Path) -> int:
    """Total size of the real files under `path` in bytes; 0 when it does not exist.

    The size comes from `_walk`, the same traversal that `rmtree` uses. It
    never follows a symlink or a junction. A link counts as 0 bytes, at the
    top or nested, and the thing that it points to is not measured. Raise
    OSError when any part of the tree cannot be listed or measured. A
    partial total is never returned as if it were the true size.
    """
    try:
        kind, info = _path_kind(path)
    except FileNotFoundError:
        return 0
    if kind == "link":
        return 0
    if kind == "file":
        return info.st_size
    return sum(item_info.st_size for _item, item_kind, item_info in _walk(path, info)
               if item_kind == "file")


def free_bytes(path: Path) -> int:
    """Free space on the drive that holds `path` (or its nearest existing parent)."""
    probe = path
    while not probe.exists() and probe.parent != probe:
        probe = probe.parent
    return shutil.disk_usage(probe).free


def disk_guard(targets: list[Path], cap_bytes: int | None = None, min_free_bytes: int | None = None,
               *, size_of=None, free_of=None, remove=None) -> str | None:
    """Keep the Cargo target directories from filling the disk.

    Remove a target that is bigger than the cap (`NIGHTLY_TARGET_CAP_GB`).
    A target whose size cannot be read completely counts as bigger than
    the cap and is removed too. The target folders are disposable Cargo
    output, and a partial size must never keep an over-cap folder alive.
    If the drive then still has less free space than the floor
    (`NIGHTLY_MIN_FREE_GB`), remove the remaining targets too, the first one
    first. Return the reason the night is UNAVAILABLE when free space is
    still below the floor after that, else None. A cap or floor of 0 turns
    that check off (the Linux defaults, so nothing is measured or removed).
    Raise OSError when a removal fails or leaves the target in place.
    `guard_disk` turns that error into an UNAVAILABLE night.
    """
    if cap_bytes is None:
        cap_bytes = TARGET_CAP_GB * GB
    if min_free_bytes is None:
        min_free_bytes = MIN_FREE_GB * GB
    if cap_bytes <= 0 and min_free_bytes <= 0:
        return None
    size_of = size_of or dir_size
    free_of = free_of or free_bytes
    remove = remove or rmtree
    free = free_of(targets[0])
    removed: set[Path] = set()

    cap_text = f"{fmt_gb(cap_bytes)} GB" if cap_bytes > 0 else "off"
    floor_text = f"{fmt_gb(min_free_bytes)} GB" if min_free_bytes > 0 else "off"

    def drop(target: Path, size: int | None, why: str) -> None:
        nonlocal free
        before = free
        remove(target)
        if os.path.lexists(target):
            raise OSError(f"disk guard could not remove {target}: the path still exists")
        removed.add(target)
        free = free_of(target)
        size_text = f"{fmt_gb(size)} GB" if size is not None else "unknown"
        log(f"disk guard: removed {target} ({why}: size {size_text}, cap {cap_text}, "
            f"free {fmt_gb(before)} -> {fmt_gb(free)} GB, floor {floor_text})")

    for target in targets:
        if cap_bytes > 0 and os.path.lexists(target):
            try:
                size = size_of(target)
            except OSError:
                drop(target, None, "size could not be read, counted as over the cap")
                continue
            if size > cap_bytes:
                drop(target, size, "over the cap")
    for target in targets:
        if min_free_bytes <= 0 or free >= min_free_bytes:
            break
        if target not in removed and os.path.lexists(target):
            try:
                size = size_of(target)
            except OSError:
                size = None
            drop(target, size, "free space below the floor")
    if min_free_bytes > 0 and free < min_free_bytes:
        return (f"not enough free disk space: {fmt_gb(free)} GB free on the drive that holds "
                f"{targets[0]}, the floor is {fmt_gb(min_free_bytes)} GB (NIGHTLY_MIN_FREE_GB); "
                "nothing was built")
    return None


def tree_path(branch: str) -> Path:
    """The branch's one stable tree path, the same every night."""
    return ROOT / "trees" / slug(branch)


def branch_targets(branch: str) -> list[Path]:
    """The Cargo target directories of one branch: CI lanes, release build, nav bootstrap."""
    targets = ROOT / "target"
    return [targets / f"{slug(branch)}-ci", targets / slug(branch), targets / "navskip"]


def guard_disk(branch: str, primary: Path) -> str | None:
    """`disk_guard` over the branch's targets, the next step's target (`primary`) first.

    A guard error (for example a target folder that cannot be removed)
    fails closed: the night is UNAVAILABLE with that reason instead of
    building into a disk the guard could not measure or clear.
    """
    try:
        return disk_guard([primary] + [target for target in branch_targets(branch) if target != primary])
    except OSError as error:
        return f"disk guard failed: {error}; nothing was built"


# ---------------------------------------------------------------- sources


def update_tree(branch: str, tree: Path, build_log: Path) -> tuple[str, str]:
    env = git_env()
    if not (tree / ".git").exists():
        tree.parent.mkdir(parents=True, exist_ok=True)
        run(git_cmd("clone", "--no-checkout", REPO_URL, str(tree)), env=env, log_to=build_log)
    git = git_cmd("-C", str(tree))
    run(git + ["remote", "set-url", "origin", REPO_URL], env=env, log_to=build_log)
    run(git + ["fetch", "--prune", "origin", f"+refs/heads/{branch}:refs/remotes/origin/{branch}"],
        env=env, log_to=build_log)
    run(git + ["checkout", "--force", "--detach", f"origin/{branch}"], env=env, log_to=build_log)
    run(git + ["submodule", "sync", "--recursive"], env=env, log_to=build_log)
    run(git + ["submodule", "update", "--init", "--recursive", "--force"], env=env, log_to=build_log)
    run(git + ["clean", "-ffdxq"], env=env, log_to=build_log)
    run(git + ["submodule", "foreach", "--recursive", "git clean -ffdxq"], env=env, log_to=build_log)
    full = run(git + ["rev-parse", "HEAD"]).stdout.strip()
    return full, full[:9]


def mirror_fetch(url: str, mirror: Path, refspecs: list[str], build_log: Path) -> None:
    env = git_env()
    if not (mirror / "HEAD").exists():
        mirror.parent.mkdir(parents=True, exist_ok=True)
        run(git_cmd("init", "--bare", "-q", str(mirror)), env=env, log_to=build_log)
    run(git_cmd("-C", str(mirror), "fetch", "-q", "--no-tags", url, *refspecs), env=env, log_to=build_log)


def has_commit(repo: Path, sha: str) -> bool:
    return run(git_cmd("-C", str(repo), "cat-file", "-e", f"{sha}^{{commit}}"), check=False).returncode == 0

# ---------------------------------------------------------------- rs2b0t API drift


# The compat contract is generated from upstream's rs2b0t-api package at the
# frozen revision named in the tested tree's abi-contract.json. A change in
# either file on upstream main is the signal that a refreeze is due. The
# check is informational: it never changes a cell's outcome or the run's
# exit status.
RS2B0T_API_FILES = ("packages/rs2b0t-api/index.d.ts", "packages/rs2b0t-api/index.js")
RS2B0T_UPSTREAM_REF = "refs/nightly/upstream-main"
# One anonymous fetch of a single branch tip. 120 s bounds a stalled network
# without consuming a step deadline; there is no retry. A miss reports
# UNAVAILABLE and the next night tries again.
RS2B0T_FETCH_TIMEOUT_S = 120
RS2B0T_MAX_COMMITS = 10
ABI_CONTRACT_REL = Path("crates/script-js/compat-js/abi-contract.json")
# One fetch per nightly run, not per branch: branches in one process share
# the fetched tip through this cache (success and failure alike).
_api_upstream: dict[tuple[str, str], tuple[str | None, str]] = {}


def read_api_freeze(tree: Path) -> tuple[str, str]:
    """The frozen rs2b0t repository URL and revision from the tested tree.

    Both come from the tree's `abi-contract.json`, never from a constant,
    so the check follows the freeze the compat contract was built from.
    """
    try:
        frozen = json.loads(rtext(tree / ABI_CONTRACT_REL))["frozen_source"]
        return frozen["repository"], frozen["revision"]
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise RuntimeError(f"freeze revision not read from {ABI_CONTRACT_REL}: {error}") from error


def _short_line(text: object, limit: int = 200) -> str:
    """One line of at most `limit` characters for a summary reason."""
    return " ".join(str(text).split())[:limit] or "unknown reason"


def _run_fetch_group(cmd: list[str], env: dict | None, timeout: float | None) -> subprocess.CompletedProcess:
    """Run one fetch in its own process group and capture its output.

    POSIX (`start_new_session=True` in `popen_group`) puts the fetch in a new
    session, so `kill_tree` (`killpg`) reaches `git-remote-https` and any other
    child. This is safe because the new group holds only this fetch subtree;
    the runner keeps its own group. Windows (`CREATE_NEW_PROCESS_GROUP` in
    `popen_group`) isolates the fetch the same way and `kill_tree`
    (`taskkill /T /F`) ends the fetch tree by PID, so only that subtree stops.
    The caller polls `note_quiet_lock` (the runner's existing lock check)
    while the fetch runs; a lock or the timeout kills the whole group.
    """
    proc = popen_group(cmd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
    track(proc.pid, lambda: kill_tree(proc.pid, proc))
    started = time.monotonic()
    out = ""
    try:
        while True:
            remaining = None if timeout is None else timeout - (time.monotonic() - started)
            if remaining is not None and remaining <= 0:
                kill_tree(proc.pid, proc)
                proc.wait()
                out, _ = proc.communicate()
                raise subprocess.TimeoutExpired(cmd, timeout, output=out)
            wait_s = 5.0 if remaining is None else min(5.0, remaining)
            try:
                out, _ = proc.communicate(timeout=wait_s)
                break
            except subprocess.TimeoutExpired:
                if note_quiet_lock():
                    kill_tree(proc.pid, proc)
                    proc.wait()
                    out, _ = proc.communicate()
                    raise QuietLockError(f"quiet lock held: {_quiet_lock_reason}") from None
                if timeout is not None and time.monotonic() - started >= timeout:
                    kill_tree(proc.pid, proc)
                    proc.wait()
                    out, _ = proc.communicate()
                    raise subprocess.TimeoutExpired(cmd, timeout, output=out)
    finally:
        untrack(proc.pid)
    return subprocess.CompletedProcess(cmd, proc.returncode, out, None)


def fetch_upstream_main(catalog: Path, repository: str,
                        timeout: float = RS2B0T_FETCH_TIMEOUT_S) -> str:
    """Fetch upstream `main` into `refs/nightly/upstream-main`; return the tip.

    The fetch moves no branch and no checkout: it only adds objects and that
    one namespaced ref, so the catalog's checked-out commit never changes.
    One fetch per process: later branches reuse the cached tip or failure.
    A held quiet lock stops the fetch before it starts; the timeout and a lock
    that appears during the fetch stop the whole process group.
    """
    key = (str(catalog), repository)
    if key not in _api_upstream:
        try:
            locked = note_quiet_lock()
            if locked:
                raise QuietLockError(f"quiet lock held: {locked}")
            fetched = _run_fetch_group(git_cmd("-C", str(catalog), "fetch", "--no-tags", repository,
                                              f"+refs/heads/main:{RS2B0T_UPSTREAM_REF}"),
                                      env=git_env(), timeout=timeout)
            if fetched.returncode != 0:
                detail = _short_line(fetched.stdout)
                suffix = f": {detail}" if detail != "unknown reason" else ""
                raise RuntimeError(f"fetch failed (exit {fetched.returncode}){suffix}")
            tip = run(git_cmd("-C", str(catalog), "rev-parse", f"{RS2B0T_UPSTREAM_REF}^{{commit}}"),
                      env=git_env(), check=False).stdout.strip()
            if not tip:
                raise RuntimeError("fetch ok but the upstream ref is empty")
        except subprocess.TimeoutExpired:
            _api_upstream[key] = (None, f"fetch timed out after {timeout:g} s")
        except (OSError, RuntimeError) as error:
            _api_upstream[key] = (None, _short_line(error))
        else:
            _api_upstream[key] = (tip, "")
    tip, reason = _api_upstream[key]
    if tip is None:
        raise RuntimeError(reason)
    return tip


def _api_unavailable(repository: str | None, freeze_rev: str | None, reason: object) -> dict:
    """The `rs2b0t_api` metadata for a check that did not run to a diff."""
    return {
        "status": "unavailable",
        "repository": repository,
        "freeze_revision": freeze_rev,
        "freeze_short": (freeze_rev or "")[:8] or None,
        "upstream_revision": None,
        "upstream_short": None,
        "files": {},
        "commits": [],
        "commit_count": 0,
        "reason": _short_line(reason),
    }


def check_rs2b0t_api_drift(tree: Path | None, catalog: Path,
                           timeout: float = RS2B0T_FETCH_TIMEOUT_S) -> dict:
    """Compare the frozen rs2b0t API files against upstream `main`.

    The freeze revision comes from the tested tree's `abi-contract.json`.
    Upstream `main` is fetched once per process into the catalog checkout
    (see `fetch_upstream_main`). The result feeds `summary.json`
    (`rs2b0t_api`) and one `summary.md` line. It never raises: every
    failure reports `unavailable`, never `unchanged`.
    """
    try:
        return _check_rs2b0t_api_drift(tree, catalog, timeout)
    except Exception as error:  # informational only; the night runs on
        return _api_unavailable(None, None, f"check failed: {error}")


def _check_rs2b0t_api_drift(tree: Path | None, catalog: Path, timeout: float) -> dict:
    if tree is None:
        return _api_unavailable(None, None, "no tested tree: the sources step did not produce one")
    try:
        repository, freeze_rev = read_api_freeze(tree)
    except RuntimeError as error:
        return _api_unavailable(None, None, str(error))
    if not repository or not freeze_rev:
        return _api_unavailable(repository or None, freeze_rev or None,
                                "abi-contract.json names no frozen repository or revision")
    try:
        tip = fetch_upstream_main(catalog, repository, timeout)
    except RuntimeError as error:
        return _api_unavailable(repository, freeze_rev, str(error))
    base = {
        "repository": repository,
        "freeze_revision": freeze_rev,
        "freeze_short": freeze_rev[:8],
        "upstream_revision": tip,
        "upstream_short": tip[:8],
    }
    if not has_commit(catalog, freeze_rev):
        return {**base, "status": "unavailable", "files": {}, "commits": [], "commit_count": 0,
                "reason": f"freeze revision {freeze_rev[:8]} is not in the fetched history"}
    diff = run(git_cmd("-C", str(catalog), "diff", "--numstat", freeze_rev, tip,
                       "--", *RS2B0T_API_FILES), env=git_env(), check=False)
    if diff.returncode != 0:
        return {**base, "status": "unavailable", "files": {}, "commits": [], "commit_count": 0,
                "reason": f"comparison failed (exit {diff.returncode})"}
    files: dict[str, dict[str, int]] = {}
    for line in diff.stdout.splitlines():
        parts = line.split("\t")
        if len(parts) != 3:
            continue
        try:
            added = int(parts[0])
        except ValueError:
            added = 0
        try:
            deleted = int(parts[1])
        except ValueError:
            deleted = 0
        files[parts[2]] = {"added": added, "deleted": deleted}
    if not files:
        return {**base, "status": "unchanged", "files": {}, "commits": [], "commit_count": 0}
    logged = run(git_cmd("-C", str(catalog), "log", "--format=%H%x00%s", f"{freeze_rev}..{tip}",
                         "--", *RS2B0T_API_FILES), env=git_env(), check=False)
    if logged.returncode != 0:
        detail = _short_line(logged.stdout)
        suffix = f": {detail}" if detail != "unknown reason" else ""
        return {**base, "status": "unavailable", "files": {}, "commits": [], "commit_count": 0,
                "reason": f"commit list failed (exit {logged.returncode}){suffix}"}
    entries = []
    for line in logged.stdout.splitlines():
        sha, _, subject = line.partition("\x00")
        if sha:
            entries.append({"sha": sha[:8], "subject": subject})
    return {**base, "status": "changed", "files": files,
            "commits": entries[:RS2B0T_MAX_COMMITS], "commit_count": len(entries)}


def api_drift_md_line(info: dict) -> str:
    """The one `summary.md` line for an `rs2b0t_api` metadata dict."""
    if info.get("status") == "unchanged":
        return (f"rs2b0t API: unchanged since {info['freeze_short']} "
                f"(upstream main {info['upstream_short']})")
    if info.get("status") == "changed":
        stats = ", ".join(f"{Path(path).name} +{counts['added']} -{counts['deleted']}"
                          for path, counts in info.get("files", {}).items())
        line = (f"rs2b0t API: CHANGED since freeze {info['freeze_short']} "
                f"(upstream main {info['upstream_short']}): {stats}")
        commits = info.get("commits") or []
        if commits:
            listed = ", ".join(f"{entry['sha']} {entry['subject']}" for entry in commits)
            extra = (info.get("commit_count") or len(commits)) - len(commits)
            if extra > 0:
                listed += f" (+{extra} more)"
            line += f"; commits: {listed}"
        return line
    return f"rs2b0t API: UNAVAILABLE ({info.get('reason') or 'unknown reason'})"


def fresh_tree(branch: str, build_log: Path) -> tuple[Path, str, str]:
    """Fetch the branch tip into the bare mirrors and clone it into the tree.

    The tree holds exactly that commit and the pinned submodule commits.
    Last night's tree is removed and the clone is made again at the same
    stable path (`trees/<branch>`), so no stale file can survive and Cargo
    sees the same package paths every night and overwrites its artefacts
    instead of adding a new set per source path. Only the mirrors and the
    one tree per branch persist between nights.
    """
    env = git_env()
    mirrors = ROOT / "mirror"
    root_mirror = mirrors / "274bot.git"
    mirror_fetch(REPO_URL, root_mirror, [f"+refs/heads/{branch}:refs/heads/{branch}"], build_log)
    full = run(git_cmd("-C", str(root_mirror), "rev-parse", f"refs/heads/{branch}^{{commit}}")).stdout.strip()
    tree = tree_path(branch)
    tree.parent.mkdir(parents=True, exist_ok=True)
    rmtree(tree)
    run(git_cmd("clone", "-q", "--no-checkout", str(root_mirror), str(tree)), env=env, log_to=build_log)
    git = git_cmd("-C", str(tree))
    run(git + ["checkout", "-q", "--detach", full], env=env, log_to=build_log)
    modules = run(git + ["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.url$"],
                  check=False).stdout.splitlines()
    for line in modules:
        key, _, url = line.partition(" ")
        name = key[len("submodule."):-len(".url")]
        path = run(git + ["config", "-f", ".gitmodules", f"submodule.{name}.path"]).stdout.strip()
        pinned = run(git + ["ls-tree", full, path]).stdout.split()[2]
        sub_mirror = mirrors / f"{slug(name)}.git"
        if not (sub_mirror / "HEAD").exists() or not has_commit(sub_mirror, pinned):
            mirror_fetch(url, sub_mirror, ["+refs/heads/*:refs/heads/*"], build_log)
        if not has_commit(sub_mirror, pinned):
            mirror_fetch(url, sub_mirror, [pinned], build_log)
        run(git + ["submodule", "init", "--", path], env=env, log_to=build_log)
        run(git + ["config", f"submodule.{name}.url", str(sub_mirror)], env=env, log_to=build_log)
        run(git_cmd("-c", "protocol.file.allow=always", "-C", str(tree), "submodule", "update", "--force",
                    "--", path), env=env, log_to=build_log)
        got = run(git_cmd("-C", str(tree / path), "rev-parse", "HEAD")).stdout.strip()
        if got != pinned:
            raise RuntimeError(f"submodule {path}: HEAD {got} is not the pinned {pinned}")
    unset = [line for line in run(git + ["submodule", "status", "--recursive"]).stdout.splitlines()
             if line.startswith("-")]
    if unset:
        raise RuntimeError(f"uninitialised nested submodules: {unset}")
    if run(git + ["rev-parse", "HEAD"]).stdout.strip() != full:
        raise RuntimeError("tree HEAD is not the fetched commit")
    return tree, full, full[:9]


def prune_trees(branches: list[str]) -> None:
    """Remove every tree that is not a branch's stable tree path.

    This removes the per-commit trees (`trees/<branch>-<commit>-<stamp>`) the
    old fresh-tree scheme left behind, and the stable tree of a branch that
    is no longer tested. A removed tree is cloned again on its next night.
    """
    keep = {slug(branch) for branch in branches}
    trees = ROOT / "trees"
    for entry in trees.iterdir() if trees.is_dir() else []:
        if entry.is_dir() and entry.name not in keep:
            rmtree(entry)
            log(f"removed tree {entry.name} (not a branch's stable tree path)")


def build_env(target: Path, **extra: str) -> dict:
    # host-play's build script bakes the bundled navigation from the engine's content
    # and a decoded client-cache snapshot (BOT_NAV_SNAPSHOT_ROOT). The bake
    # defaults to revision 289; name the revision only for the other lane, so
    # the 289 build environment stays exactly what it was.
    # Keep persistent sccache writes outside the disposable build HOME.
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), ENGINE_DIR=str(ENGINE_PRISTINE / "engine"),
               BOT_NAV_SNAPSHOT_ROOT=str(NAV_SNAPSHOT), SCCACHE_DIR=str(ROOT / "sccache"), **extra)
    if REVISION != "289":
        env["BOT_NAV_REVISION"] = REVISION
    return env


def frontend_bins() -> list[str]:
    return ["tui-play", "panel-play"] if "panel" in STEPS else ["tui-play"]


def cargo_frontends(tree: Path, env: dict, build_log: Path, bins: list[str], timeout: float | None) -> None:
    pkgs = ["tui" if name == "tui-play" else "panel" for name in bins]
    cmd = ["cargo", "build", "--locked", "--release"]
    if pkgs and all(
        (tree / "crates" / pkg / "Cargo.toml").is_file()
        and "scenario-luau =" in rtext(tree / "crates" / pkg / "Cargo.toml")
        for pkg in pkgs
    ):
        cmd += ["--features", "scenario-luau"]
    for pkg, name in zip(pkgs, bins):
        cmd += ["-p", pkg, "--bin", name]
    run(cmd, cwd=tree, env=env, log_to=build_log, timeout=timeout)

def snapshot_ready() -> bool:
    return any(NAV_SNAPSHOT.glob("*/versionlist"))


def configured_input_unavailable() -> str | None:
    host_reason = os.environ.get("NIGHTLY_INPUT_UNAVAILABLE")
    if host_reason:
        return host_reason
    missing = []
    if os.environ.get("NIGHTLY_NAV_SNAPSHOT") and not snapshot_ready():
        missing.append(f"missing configured input NIGHTLY_NAV_SNAPSHOT: {NAV_SNAPSHOT} "
                       "(no decoded versionlist)")
    inputs = [
        ("NIGHTLY_FROZEN_CATALOG", "directory"),
        ("NIGHTLY_CATALOGS_ROOT", "directory"),
        ("NIGHTLY_MULTIWAY_CSV", "file"),
    ]
    for setting, kind in inputs:
        value = os.environ.get(setting)
        if value:
            path = Path(value)
            if not (path.is_dir() if kind == "directory" else path.is_file()):
                missing.append(f"missing configured input {setting}: {path} (expected {kind})")
    if os.environ.get("NIGHTLY_NAV_FIXTURE"):
        for path in (NAV_FIXTURE, NAV_FIXTURE.with_suffix(".navflags")):
            if not path.is_file():
                missing.append(f"missing configured input NIGHTLY_NAV_FIXTURE: {path} (expected file)")
    return "; ".join(missing) or None


def bootstrap_nav_snapshot(tree: Path, run_dir: Path, build_log: Path, timeout: float | None) -> None:
    """Create the decoded client-cache snapshot the navigation bake reads.

    The snapshot is what the client itself decodes from the engine's cache on
    first login. Build a tui-play without bundled navigation, let one cell log
    in against a fresh engine, and keep the snapshot it decoded.
    """
    log("nav snapshot missing or stale: bootstrapping it from a navigation-free build")
    skip_target = ROOT / "target" / "navskip"
    cargo_frontends(tree, build_env(skip_target, BOT_NAV_BUILD="skip"), build_log, ["tui-play"], timeout)
    work = ROOT / "work" / "nav-snapshot"
    rmtree(work)
    home, tmp = work / "home", work / "tmp"
    home.mkdir(parents=True)
    tmp.mkdir(parents=True)
    ok, detail = engine_start(run_dir)
    if not ok:
        raise RuntimeError(f"nav snapshot bootstrap: engine unavailable: {detail}")
    try:
        run_tui(isolated_command(tui_cmd(skip_target / "release" / f"tui-play{EXE}", "walk")),
                cell_env(home, tmp, work / "evidence", "walk", NAME_PREFIX), work, work / "stderr.log", 600)
    finally:
        engine_stop(None)
    decoded = [path.parent for path in
               (home / ".274bot" / UNPACK_DIR).glob(f"revision-{REVISION}/*/*/*/versionlist")]
    if not decoded:
        raise RuntimeError("nav snapshot bootstrap: the client decoded no snapshot; "
                           f"see {work / 'stderr.log'}")
    staging = NAV_SNAPSHOT.with_name(NAV_SNAPSHOT.name + ".new")
    rmtree(staging)
    staging.mkdir(parents=True)
    for path in decoded:
        shutil.copytree(path, staging / path.name)
    rmtree(NAV_SNAPSHOT)
    staging.rename(NAV_SNAPSHOT)
    rmtree(work)
    log(f"nav snapshot ready: {[path.name for path in decoded]}")


def apply_274_inventory_overlay(tree: Path) -> None:
    """Use the pinned-content inventory for the revision-274 nav bake.

    The tested branch's manifest includes a test-only script absent from the
    pinned 274 content commit. Keep the lane-specific correction in the runner
    checkout and overlay it only on revision-274 build trees.
    """
    if REVISION != "274":
        return
    target = tree / "crates" / "nav-planner" / "src" / "required-content-274.tsv"
    if not NAV_274_REQUIRED_CONTENT.is_file():
        raise RuntimeError(f"revision-274 nav inventory missing: {NAV_274_REQUIRED_CONTENT}")
    if not target.is_file():
        raise RuntimeError(f"tested tree's revision-274 nav inventory missing: {target}")
    if NAV_274_REQUIRED_CONTENT.read_bytes() != target.read_bytes():
        shutil.copyfile(NAV_274_REQUIRED_CONTENT, target)
        log("274: applied pinned-content nav inventory overlay")
    else:
        log("274: pinned-content nav inventory overlay already current")


LOCAL_DATA_OUTPUTS = (
    Path("crates/api/data/game-data"),
    Path("target/local-data"),
    Path("tools/game-data/gather-sites-hidden.json"),
)
LOCAL_DATA_REQUIRED_OUTPUTS = (
    Path("crates/api/data/game-data/274.json"),
    Path("crates/api/data/game-data/289.json"),
    Path("crates/api/data/game-data/274/debug.json"),
    Path("crates/api/data/game-data/289/debug.json"),
    Path("crates/api/data/game-data/274/quests.json"),
    Path("crates/api/data/game-data/289/quests.json"),
    Path("crates/api/data/game-data/274/gathering.json"),
    Path("crates/api/data/game-data/289/gathering.json"),
    Path("crates/api/data/game-data/274/bank_npcs.json"),
    Path("crates/api/data/game-data/289/bank_npcs.json"),
    Path("crates/api/data/game-data/289/prereq_steps.json"),
    Path("crates/api/data/game-data/bank-catalog.json"),
    Path("crates/api/data/game-data/cook-catalog.json"),
    Path("crates/api/data/game-data/gather-catalog.json"),
    Path("target/local-data/prereq-crossings-289.json"),
    Path("tools/game-data/gather-sites-hidden.json"),
) + tuple(
    Path(f"target/local-data/nav/{revision}/{name}")
    for revision in ("274", "289")
    for name in ("274bot.navpack", "274bot.navflags")
)


def _tree_sha256(root: Path, *, excluded: tuple[str, ...] = (),
                 ignored_names: tuple[str, ...] = (".git", ".DS_Store", "__pycache__",
                                                    "node_modules", "runtime", "target")) -> str:
    """Hash file names and bytes in a tree, following only contained input symlinks."""
    root = Path(root)
    digest = hashlib.sha256()
    if not root.exists() and not root.is_symlink():
        raise FileNotFoundError(f"local-data input does not exist: {root}")

    def excluded_path(relative: Path) -> bool:
        if any(part in ignored_names or part.startswith("db.sqlite") for part in relative.parts):
            return True
        value = relative.as_posix()
        return any(value == prefix or value.startswith(prefix + "/") for prefix in excluded)

    def record(kind: bytes, relative: Path, extra: bytes = b"") -> None:
        name = relative.as_posix().encode("utf-8")
        digest.update(kind)
        digest.update(len(name).to_bytes(4, "big"))
        digest.update(name)
        digest.update(len(extra).to_bytes(8, "big"))
        digest.update(extra)

    def file_bytes(path: Path) -> None:
        with path.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1 << 20), b""):
                digest.update(chunk)

    def visit(directory: Path, prefix: Path, ancestors: frozenset[Path]) -> None:
        resolved = directory.resolve(strict=True)
        if resolved in ancestors:
            raise RuntimeError(f"circular symlink in local-data input tree: {directory}")
        ancestors = ancestors | {resolved}
        for child in sorted(directory.iterdir(), key=lambda path: path.name):
            relative = prefix / child.name
            if excluded_path(relative):
                continue
            info = child.lstat()
            if stat.S_ISLNK(info.st_mode):
                target = child.resolve(strict=True)
                record(b"L", relative, os.readlink(child).encode("utf-8"))
                if target.is_file():
                    record(b"F", relative, target.stat().st_size.to_bytes(8, "big"))
                    file_bytes(target)
                elif target.is_dir():
                    visit(target, relative, ancestors)
                else:
                    raise RuntimeError(f"unsupported local-data input link: {child}")
            elif stat.S_ISDIR(info.st_mode):
                record(b"D", relative)
                visit(child, relative, ancestors)
            elif stat.S_ISREG(info.st_mode):
                record(b"F", relative, info.st_size.to_bytes(8, "big"))
                file_bytes(child)
            else:
                raise RuntimeError(f"unsupported local-data input file: {child}")

    if root.is_file():
        record(b"F", Path(root.name), root.stat().st_size.to_bytes(8, "big"))
        file_bytes(root)
    elif root.is_dir():
        visit(root, Path(), frozenset())
    else:
        raise RuntimeError(f"local-data input is not a file or directory: {root}")
    return digest.hexdigest()


def local_data_environment(tree: Path, target: Path) -> dict[str, str]:
    """Bind each generator revision only to its exact staged or configured inputs."""
    environment = os.environ.copy()
    environment.pop("BOT_NAV_BUILD", None)
    environment.pop("GAME_DATA_289_PREREQ_CROSSINGS", None)
    environment["CARGO_TARGET_DIR"] = str(target)
    environment["RS2B0T"] = str(CATALOG)
    for revision in ("274", "289"):
        engine_setting = f"NIGHTLY_GAME_DATA_{revision}_ENGINE"
        content_setting = f"NIGHTLY_GAME_DATA_{revision}_CONTENT"
        engine_value = environment.get(engine_setting)
        content_value = environment.get(content_setting)
        if revision == REVISION:
            engine_value = engine_value or str(ENGINE_PRISTINE / "engine")
            content_value = content_value or str(ENGINE_PRISTINE / "content")
        missing = [
            name for name, value in ((engine_setting, engine_value), (content_setting, content_value))
            if not value
        ]
        if missing:
            generator_names = [name.replace("NIGHTLY_", "") for name in missing]
            raise RuntimeError(
                f"missing local-data input {', '.join(generator_names)}: this revision-{REVISION} "
                f"nightly stages only its revision at {ENGINE_PRISTINE}; stage the exact "
                f"revision-{revision} engine and content roots on this host and set "
                f"{engine_setting} and {content_setting}"
            )
        for kind, value, setting in (
            ("ENGINE", engine_value, engine_setting),
            ("CONTENT", content_value, content_setting),
        ):
            path = Path(value).expanduser()
            if not path.is_dir():
                raise RuntimeError(
                    f"missing local-data input GAME_DATA_{revision}_{kind}: {path}; "
                    f"set {setting} to the exact revision-{revision} {kind.lower()} root"
                )
            environment[f"GAME_DATA_{revision}_{kind}"] = str(path.resolve())
    return environment


def local_data_identity(tree: Path, environment: dict[str, str]) -> str:
    """Fingerprint generator code, both exact input revisions, and catalog sources."""
    identity = {
        "schema": 1,
        "revisions": {
            revision: {
                kind.lower(): _tree_sha256(
                    Path(environment[f"GAME_DATA_{revision}_{kind}"]),
                    excluded=("data/players",),
                )
                for kind in ("ENGINE", "CONTENT")
            }
            for revision in ("274", "289")
        },
        "generator_sources": {
            "tools/local-data": _tree_sha256(tree / "tools/local-data"),
            "tools/game-data": _tree_sha256(
                tree / "tools/game-data", excluded=("gather-sites-hidden.json",)
            ),
            "crates": _tree_sha256(
                tree / "crates", excluded=("api/data/game-data", "api/data/shops")
            ),
            "vendor/fr-client-rust": _tree_sha256(tree / "vendor/fr-client-rust"),
            "Cargo.toml": _tree_sha256(tree / "Cargo.toml"),
            "Cargo.lock": _tree_sha256(tree / "Cargo.lock"),
            "rust-toolchain.toml": _tree_sha256(tree / "rust-toolchain.toml"),
            ".cargo": _tree_sha256(tree / ".cargo"),
        },
        "catalog": _tree_sha256(Path(environment["RS2B0T"])),
    }
    encoded = json.dumps(identity, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def _local_data_output_hashes(output_root: Path) -> dict[str, str] | None:
    hashes = {}
    for relative in LOCAL_DATA_OUTPUTS:
        path = output_root / relative
        if not path.exists() and not path.is_symlink():
            return None
        hashes[relative.as_posix()] = _tree_sha256(path)
    return hashes


def _restore_local_data_cache(entry: Path, tree: Path, identity: str) -> bool:
    try:
        manifest = json.loads((entry / "manifest.json").read_text(encoding="utf-8"))
        if manifest.get("identity") != identity:
            return False
        outputs = manifest.get("outputs")
        if not isinstance(outputs, dict) or set(outputs) != {path.as_posix() for path in LOCAL_DATA_OUTPUTS}:
            return False
        output_root = entry / "outputs"
        for relative in LOCAL_DATA_OUTPUTS:
            path = output_root / relative
            if _tree_sha256(path) != outputs[relative.as_posix()]:
                return False
    except (OSError, ValueError, RuntimeError, TypeError):
        return False

    for relative in LOCAL_DATA_OUTPUTS:
        destination = tree / relative
        if destination.exists() or destination.is_symlink():
            rmtree(destination)
        source = output_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, destination)
        else:
            shutil.copy2(source, destination)
    return True


def _store_local_data_cache(entry: Path, tree: Path, identity: str) -> None:
    output_hashes = _local_data_output_hashes(tree)
    if output_hashes is None:
        raise RuntimeError("local-data generator omitted a cache output")
    for relative in LOCAL_DATA_REQUIRED_OUTPUTS:
        if not (tree / relative).is_file():
            raise RuntimeError(f"local-data generator omitted required output: {tree / relative}")

    entry.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=f".{identity}.", dir=entry.parent))
    try:
        output_root = staging / "outputs"
        for relative in LOCAL_DATA_OUTPUTS:
            source = tree / relative
            destination = output_root / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            if source.is_dir():
                shutil.copytree(source, destination)
            else:
                shutil.copy2(source, destination)
        (staging / "manifest.json").write_text(
            json.dumps({"identity": identity, "outputs": output_hashes}, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        if entry.exists() or entry.is_symlink():
            rmtree(entry)
        os.replace(staging, entry)
    finally:
        if staging.exists() or staging.is_symlink():
            rmtree(staging)


def _build_log_tail(build_log: Path) -> str:
    try:
        lines = build_log.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return ""
    return "\n".join(lines[-30:])[-4000:]


def _append_build_log(build_log: Path, text: str) -> None:
    with build_log.open("a", encoding="utf-8") as output:
        output.write(text.rstrip() + "\n")


def restore_purged_game_data(tree: Path, purged_data_dir: Path | None = None) -> str:
    """Restore the verified original API data for one rewritten pre-ADR commit."""
    purged_data_dir = purged_data_dir or PURGED_DATA_DIR
    manifest_path = purged_data_dir / "manifest.tsv"
    readme_path = purged_data_dir / "README.md"
    head = run(git_cmd("-C", str(tree), "rev-parse", "HEAD")).stdout.strip()
    try:
        rows = manifest_path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise RuntimeError(
            f"pre-ADR-0019 data for commit {head} is unavailable: cannot read {manifest_path}; "
            f"see {readme_path}"
        ) from error
    if not rows:
        raise RuntimeError(
            f"no purged-data archive matches tree commit {head}; see {readme_path}"
        )
    columns = rows[0].split("\t")
    try:
        commit_column, digest_column = columns.index("new"), columns.index("sha256")
    except ValueError as error:
        raise RuntimeError(f"invalid purged-data manifest {manifest_path}; see {readme_path}") from error
    digests: dict[str, str] = {}
    for line_number, line in enumerate(rows[1:], 2):
        if not line:
            continue
        values = line.split("\t")
        if len(values) <= max(commit_column, digest_column):
            raise RuntimeError(f"invalid purged-data manifest row {line_number}: {manifest_path}")
        commit_value, digest_value = values[commit_column], values[digest_column]
        if not re.fullmatch(r"[0-9a-f]{40}", commit_value) or not re.fullmatch(r"[0-9a-f]{64}", digest_value):
            raise RuntimeError(f"invalid purged-data manifest row {line_number}: {manifest_path}")
        digests[commit_value] = digest_value

    ancestors = run(git_cmd("-C", str(tree), "rev-list", "HEAD")).stdout.splitlines()
    selected = next((commit_value for commit_value in ancestors if commit_value in digests), None)
    if selected is None:
        raise RuntimeError(
            f"no purged-data archive matches tree commit {head} or any ancestor; "
            f"see {readme_path}"
        )
    archive_path = purged_data_dir / f"{selected}.tar"
    if not archive_path.is_file() or archive_path.is_symlink():
        raise RuntimeError(
            f"purged-data archive for commit {selected} is missing: {archive_path}; "
            f"see {readme_path}"
        )
    actual_digest = sha256(archive_path)
    expected_digest = digests[selected]
    if actual_digest != expected_digest:
        raise RuntimeError(
            f"purged-data archive SHA-256 mismatch for commit {selected}: "
            f"expected {expected_digest}, got {actual_digest}"
        )

    members: list[tarfile.TarInfo]
    with tarfile.open(str(archive_path), mode="r:") as bundle:
        members = bundle.getmembers()
        seen: set[str] = set()
        for member in members:
            relative = PurePosixPath(member.name)
            allowed_parent = relative.parts in (("crates",), ("crates", "api"))
            if (relative.is_absolute() or not relative.parts or ".." in relative.parts
                    or "\\" in member.name
                    or (not allowed_parent and relative.parts[:3] != ("crates", "api", "data"))
                    or (allowed_parent and not member.isdir())):
                raise RuntimeError(f"unsafe purged-data archive member: {member.name!r}")
            canonical = relative.as_posix()
            if canonical in seen:
                raise RuntimeError(f"duplicate purged-data archive member: {member.name!r}")
            seen.add(canonical)
            if not (member.isdir() or member.isfile()):
                raise RuntimeError(f"unsupported purged-data archive member: {member.name!r}")

        for parent in (tree / "crates", tree / "crates" / "api"):
            if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
                raise RuntimeError(f"unsafe destination parent for purged game data: {parent}")

        data_root = tree / "crates" / "api" / "data"
        if data_root.exists() or data_root.is_symlink():
            rmtree(data_root)
        for member in members:
            relative = PurePosixPath(member.name)
            destination = tree.joinpath(*relative.parts)
            if member.isdir():
                destination.mkdir(parents=True, exist_ok=True)
                continue
            destination.parent.mkdir(parents=True, exist_ok=True)
            source = bundle.extractfile(member)
            if source is None:
                raise RuntimeError(f"purged-data archive member has no data: {member.name}")
            with source, destination.open("wb") as output:
                shutil.copyfileobj(source, output, length=1 << 20)
            os.chmod(destination, member.mode & 0o777)
    return selected


def prepare_build_data(tree: Path, target: Path, build_log: Path,
                       timeout: float | None = None) -> None:
    """Generate post-ADR data once per input identity or restore a legacy archive."""
    if not (tree / "tools/local-data/build.py").is_file():
        commit = restore_purged_game_data(tree)
        message = f"restored pre-ADR-0019 data for commit {commit} from {PURGED_DATA_DIR}"
        _append_build_log(build_log, message)
        log(message)
        return

    environment = local_data_environment(tree, target)
    identity = local_data_identity(tree, environment)
    cache_root = ROOT / "local-data-cache"
    entry = cache_root / identity
    if _restore_local_data_cache(entry, tree, identity):
        message = f"local-data cache hit: {identity}"
        _append_build_log(build_log, message)
        log(message)
        return

    message = f"local-data cache miss: {identity}; generating for exact revision inputs"
    _append_build_log(build_log, message)
    log(message)
    try:
        run([sys.executable, "tools/local-data/build.py"], cwd=tree, env=environment,
            log_to=build_log, timeout=timeout)
    except subprocess.CalledProcessError as error:
        detail = _build_log_tail(build_log) or str(error)
        raise RuntimeError(f"local-data generation failed (exit {error.returncode}):\n{detail}") from error
    _store_local_data_cache(entry, tree, identity)


def prepare_nightly_data(tree: Path, target: Path, build_log: Path,
                         timeout: float | None = None) -> None:
    """Apply lane-specific inputs and prepare the tree's game data."""
    apply_274_inventory_overlay(tree)
    try:
        prepare_build_data(tree, target, build_log, timeout)
    except subprocess.TimeoutExpired:
        raise
    except (OSError, RuntimeError) as error:
        message = f"local-data preparation failed: {error}"
        _append_build_log(build_log, message)
        raise RuntimeError(message) from error


def build(tree: Path, target: Path, run_dir: Path, build_log: Path, *,
          data_prepared: bool = False) -> dict[str, Path]:
    deadline = step_deadline("build", time.monotonic())
    remaining = lambda: max(60.0, deadline - time.monotonic())  # noqa: E731
    if not data_prepared:
        prepare_nightly_data(tree, target, build_log, remaining())
    bins = frontend_bins()
    if not snapshot_ready():
        if os.environ.get("NIGHTLY_NAV_SNAPSHOT"):
            raise RuntimeError(f"missing configured input NIGHTLY_NAV_SNAPSHOT: {NAV_SNAPSHOT} "
                               "(no decoded versionlist)")
        bootstrap_nav_snapshot(tree, run_dir, build_log, remaining())
    try:
        cargo_frontends(tree, build_env(target), build_log, bins, remaining())
    except subprocess.CalledProcessError:
        # A changed engine cache invalidates the snapshot; refresh it once and retry.
        if (os.environ.get("NIGHTLY_NAV_SNAPSHOT")
                or "decoded navigation cache" not in rtext(build_log)[-20000:]):
            raise
        bootstrap_nav_snapshot(tree, run_dir, build_log, remaining())
        cargo_frontends(tree, build_env(target), build_log, bins, remaining())
    return {name: target / "release" / f"{name}{EXE}" for name in bins}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_source_manifest(run_dir: Path) -> None:
    """Write hashes for every regular run file before publishing DONE."""
    files = sorted(
        (path for path in run_dir.rglob("*") if path.is_file() and not path.is_symlink()
         and path.name != "SHA256SUMS"),
        key=lambda path: path.relative_to(run_dir).as_posix(),
    )
    rows = [f"{sha256(path)}  {path.relative_to(run_dir).as_posix()}" for path in files]
    wtext(run_dir / "SHA256SUMS", "\n".join(rows) + "\n")


# ---------------------------------------------------------------- engine and session


def _check_engine_endpoint(host: str, game_port: int, http_port: int) -> tuple[bool, str, str]:
    """Check one engine endpoint's /crc identity and game TCP port."""
    url = f"http://{host}:{http_port}/crc"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(url, timeout=15) as response:
            body = response.read()
    except OSError as error:
        return False, f"{url}: {error}", ""
    digest = hashlib.sha256(body).hexdigest()
    if ENGINE_CRC_SHA256 and (len(body) != 40 or digest != ENGINE_CRC_SHA256):
        return False, (f"identity mismatch: {url}: {len(body)} bytes, sha256 {digest}, "
                       f"expected 40 bytes {ENGINE_CRC_SHA256}"), digest
    try:
        socket.create_connection((host, game_port), timeout=15).close()
    except OSError as error:
        return False, f"{host}:{game_port}: {error}", digest
    return True, f"{host}:{game_port}/{http_port}", digest


def engine_check() -> tuple[bool, str]:
    """A running engine (or every configured slot) answers /crc with its identity and game port."""
    if ENGINE_SLOTS:
        checked: list[str] = []
        first_digest = ""
        for host, game_port, http_port in ENGINE_SLOTS:
            ok, detail, digest = _check_engine_endpoint(host, game_port, http_port)
            if not ok:
                return False, detail
            if not first_digest:
                first_digest = digest
            checked.append(detail)
        return True, (
            f"{ENGINE_LABEL} ({len(checked)} slots: {', '.join(checked)}), "
            f"/crc sha256 {first_digest[:16]}"
        )
    ok, detail, digest = _check_engine_endpoint(ENGINE_HOST, GAME_PORT, HTTP_PORT)
    if not ok:
        return False, detail
    return True, f"{ENGINE_LABEL} at {detail}, /crc sha256 {digest[:16]}"


def remote_engine_failure(detail: str) -> str:
    """Keep an answered HTTP identity mismatch separate from an unreachable engine."""
    if detail.startswith("identity mismatch:"):
        return f"{ENGINE_LABEL} {detail}"
    return f"{ENGINE_LABEL} not reachable: {detail}"


def copy_engine(run_dir: Path | None) -> None:
    if IS_WINDOWS:
        rmtree(ENGINE_RUN)
        shutil.copytree(ENGINE_PRISTINE, ENGINE_RUN)
    else:
        run(["rsync", "-a", "--delete", f"{ENGINE_PRISTINE}/", f"{ENGINE_RUN}/"],
            log_to=run_dir / "engine-control.log" if run_dir else None)


def engine_start(run_dir: Path) -> tuple[bool, str]:
    """Local: a fresh engine from the pristine copy (empty saves and account DB).

    Remote: a fresh copy of the engine data the clients read, and a check that
    the running engine answers; it is never started, stopped or changed.
    """
    if ENGINE_MODE == "remote":
        copy_engine(run_dir)
        return engine_check()
    engine_stop(None)
    try:
        copy_engine(run_dir)
        run([str(ENGINE_RUN / f"start-{ENGINE_SCRIPT_REVISION}.sh")], cwd=ENGINE_RUN,
            log_to=run_dir / "engine-control.log")
    except subprocess.CalledProcessError as error:
        return False, f"failed to start: {error}"
    return True, "fresh copy started, stopped after the run"


def engine_stop(run_dir: Path | None) -> None:
    if ENGINE_MODE == "remote" or not (ENGINE_RUN / "runtime" / "pids" / "engine.pid").exists():
        return
    control = run_dir / "engine-control.log" if run_dir else None
    run([str(ENGINE_RUN / f"stop-{ENGINE_SCRIPT_REVISION}.sh")], cwd=ENGINE_RUN, log_to=control, check=False,
        quiet_sensitive=False)
    if run_dir:
        engine_log = ENGINE_RUN / "runtime" / "logs" / "engine.log"
        if engine_log.is_file():
            shutil.copyfile(engine_log, run_dir / "engine.log")


CONSOLE_PS = r"""
$ErrorActionPreference = 'Stop'
$consoleUser = [string](Get-CimInstance Win32_ComputerSystem).UserName
$sessions = (query user 2>&1 | Out-String)
$pattern = '(?im)^\s*>?' + [regex]::Escape($env:USERNAME) + '\s+console\s+(\d+)\s+Active'
$m = [regex]::Match($sessions, $pattern)
[ordered]@{
  console_user = $consoleUser
  expected_user = "$env:COMPUTERNAME\$env:USERNAME"
  console_session_id = $(if ($m.Success) { [int]$m.Groups[1].Value } else { $null })
  own_session_id = [int](Get-Process -Id __PID__).SessionId
  query_user = $sessions.Trim()
} | ConvertTo-Json -Compress
"""


def console_session() -> tuple[bool, str, dict]:
    """The scenario driver's checks: this user is the console user, its console
    session is Active (the ID is read, not pinned), and this process runs in it."""
    if not REQUIRE_CONSOLE:
        return True, "console session not required on this platform", {}
    script = CONSOLE_PS.replace("__PID__", str(os.getpid()))
    try:
        out = run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script], timeout=60).stdout
        facts = json.loads(out.strip().splitlines()[-1])
    except (subprocess.SubprocessError, OSError, ValueError, IndexError) as error:
        return False, f"BotTest console session not active (check failed: {error})", {}
    if str(facts.get("console_user", "")).lower() != str(facts.get("expected_user", "")).lower():
        return False, f"BotTest console session not active (console user is {facts.get('console_user')!r})", facts
    if facts.get("console_session_id") is None:
        return False, "BotTest console session not active (query user shows no Active console session)", facts
    if facts.get("own_session_id") != facts.get("console_session_id"):
        return False, (f"BotTest console session not active (runner is in session {facts.get('own_session_id')}, "
                       f"console is {facts.get('console_session_id')})"), facts
    return True, f"console session {facts['console_session_id']} active", facts


# ---------------------------------------------------------------- results


@dataclass
class CellResult:
    cell: str
    result: str  # PASS, FAIL, TIMEOUT, ERROR, UNAVAILABLE, NOT_RUN, SKIP
    branch: str
    commit: str
    platform: str
    frontend: str = "tui"
    renderer: str | None = None  # "cpu" (BOT_CPU=1) or "gpu"
    ticks: int | None = None
    wall_s: float | None = None
    first_failure: str | None = None
    exit_code: int | None = None
    reason: str | None = None
    gate: str | None = None  # "--pair-core" when the cell ran under the pair witness
    started: str | None = None
    latency_band: str | None = None  # "rtt50" on latency-lane rows, else None
    latency_rtt_ms: int | None = None
    latency_class: str | None = None  # script-computed; see classify_latency
    receipt: dict | None = field(default=None, repr=False)


@dataclass
class LaneResult:
    lane: str
    result: str  # PASS, FAIL, TIMEOUT, UNAVAILABLE, NOT_RUN
    branch: str
    commit: str
    platform: str
    command: str = ""
    exit_code: int | None = None
    wall_s: float | None = None
    tests: dict | None = None  # summed `test result:` lines
    failed_tests: list[str] = field(default_factory=list)
    first_failure: str | None = None
    reason: str | None = None
    started: str | None = None


def find_receipt(text: str, cell: str) -> dict | None:
    decoder = json.JSONDecoder()
    found = None
    for match in RECEIPT_START.finditer(text):
        try:
            value, _ = decoder.raw_decode(text, match.start())
        except json.JSONDecodeError:
            continue
        if value.get("scenario") == cell and value.get("outcome") in ("PASS", "FAIL", "UNAVAILABLE"):
            found = value
    return found


def record_receipt(result: CellResult, receipt: dict) -> None:
    result.receipt = receipt
    result.result = receipt["outcome"]
    result.ticks = receipt.get("ticks")
    if result.result == "FAIL":
        result.first_failure = (
            receipt.get("message") or receipt.get("failure") or receipt.get("predicate") or ""
        )[:400]
    elif result.result == "UNAVAILABLE":
        result.reason = (
            receipt.get("message") or receipt.get("failure") or receipt.get("predicate") or ""
        )[:400]


# A frontend with an UNAVAILABLE outcome still prints its plain FAIL line.
# It also prints the outcome on its own line (`FAIL: UNAVAILABLE: ...`).
# The JSON record is the authority. This line is the fallback when the
# record does not parse, so the outcome stays UNAVAILABLE in each frontend.
UNAVAILABLE_LINE = re.compile(r"^FAIL: (UNAVAILABLE: .+)$", re.M)


def verdict_line(text: str, cell: str) -> re.Match | None:
    """The plain PASS/FAIL verdict line for one cell.

    The panel prints the live name with its `script_` prefix. The TUI
    prints the bare cell name. Accept each form.
    """
    return re.search(
        rf"\b(PASS|FAIL): (?:live (?:script_)?|file scenario ){re.escape(cell)}\b",
        text,
    )


def apply_cell_outcome(result: CellResult, cell: str, frontend: str, combined: str, stderr_text: str,
                       out_text: str, timed_out: bool, cut_by_deadline: bool, cap_s: int) -> dict | None:
    """Set one finished cell's result from its output. Return its receipt.

    The parsed JSON record wins. Without it, a printed UNAVAILABLE line
    wins over the plain FAIL verdict line. The other fallbacks keep the
    runner's own states: TIMEOUT, NOT_RUN, the panel pair-gate
    UNAVAILABLE, and ERROR when no witness printed at all.
    """
    receipt = find_receipt(combined, cell)
    if receipt is not None:
        record_receipt(result, receipt)
        return receipt
    unavailable = UNAVAILABLE_LINE.search(combined)
    verdict = verdict_line(combined, cell)
    if unavailable is not None:
        result.result = "UNAVAILABLE"
        result.reason = unavailable.group(1).strip()[:400]
    elif verdict is not None:
        # The verdict line printed but its JSON record did not parse.
        result.result = verdict.group(1)
        result.reason = "verdict line without a parsable JSON record"
        if result.result == "FAIL":
            result.first_failure = first_failure_line(stderr_text) or verdict.group(0)
    elif timed_out:
        result.result = "TIMEOUT"
        bound = f"{frontend} step deadline reached" if cut_by_deadline else f"runner cap {cap_s}s reached"
        result.first_failure = (f"{bound} without a PASS/FAIL receipt; "
                                f"last: {first_failure_line(stderr_text) or '-'}")[:400]
    elif _stop.is_set():
        result.result, result.reason = "NOT_RUN", "run interrupted while this cell ran"
    elif frontend == "panel" and PAIR_GATE_REFUSAL in stderr_text:
        result.result = "UNAVAILABLE"
        result.reason = ("paired proof: panel-play has no --pair-core gate; the tui step runs it under "
                         "--pair-core")
        result.first_failure = first_failure_line(stderr_text)
    else:
        result.result = "ERROR"
        result.first_failure = first_failure_line(stderr_text) or first_failure_line(out_text)
    return None


def first_failure_line(text: str) -> str | None:
    for line in text.splitlines():
        line = line.strip()
        if line and FAILURE_HINT.search(line):
            return line[:400]
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    return lines[-1][:400] if lines else None


# ---------------------------------------------------------------- cells


def private_dirs(home: Path, tmp: Path) -> dict:
    env = {"HOME": str(home), "TMPDIR": str(tmp)}
    if IS_WINDOWS:
        roaming, local = home / "AppData" / "Roaming", home / "AppData" / "Local"
        roaming.mkdir(parents=True, exist_ok=True)
        local.mkdir(parents=True, exist_ok=True)
        env.update(USERPROFILE=str(home), APPDATA=str(roaming), LOCALAPPDATA=str(local),
                   TEMP=str(tmp), TMP=str(tmp))
    return env


def base_env() -> dict:
    env = {"PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin")}
    quiet_lock = os.environ.get("NIGHTLY_QUIET_LOCK")
    if quiet_lock:
        env["NIGHTLY_QUIET_LOCK"] = quiet_lock
    if IS_WINDOWS:
        upper = {key.upper(): value for key, value in os.environ.items()}
        env.update({key: upper[key] for key in WINDOWS_SYSTEM_ENV if key in upper})
    return env


def launch_profile() -> str:
    """Built-in profile name passed to --profile (avoids legacy servers.json)."""
    if not IS_WINDOWS and JOB == "quest" and PROFILE == "local-289q":
        return f"local-{REVISION}"
    return PROFILE


def cell_env(home: Path, tmp: Path, evidence: Path, cell: str, prefix: str,
             game_port: int | None = None) -> dict:
    del game_port  # Endpoint overrides travel on the CLI via engine_flags().
    env = base_env()
    env.update(private_dirs(home, tmp))
    env.update({
        "TERM": "xterm-256color",
        "LANG": "C.UTF-8",
        "BOT_LIVE_NAME_PREFIX": prefix,
        "LIVE_EVIDENCE_DIR": str(evidence),
        "RS2B0T": str(CATALOG),
        "ENGINE_DIR": str(ENGINE_RUN / "engine"),
        "BOT_NAV_SNAPSHOT_ROOT": str(NAV_SNAPSHOT),
    })
    env.pop("QUESTER_TICK_MS", None)
    if JOB_DEFAULTS["tick_ms"] is not None:
        env["QUESTER_TICK_MS"] = str(JOB_DEFAULTS["tick_ms"])
    if ISOHOME:
        env["ISOHOME_DIR"] = str(home)
        if os.environ.get("ISOHOME_ROOT"):
            env["ISOHOME_ROOT"] = os.environ["ISOHOME_ROOT"]
    if not GPU_CELLS.search(cell):
        env["BOT_CPU"] = "1"
    return env


def engine_flags(game_port: int | None = None, http_port: int | None = None,
                 host: str | None = None) -> list[str]:
    if http_port is not None or host is not None:
        # Dedicated engine slot: both game and HTTP asset endpoints target the slot.
        slot_host = host or ENGINE_HOST
        slot_game = GAME_PORT if game_port is None else game_port
        slot_http = HTTP_PORT if http_port is None else http_port
        return ["--host", slot_host, "--port", str(slot_game), "--asset-host", slot_host,
                "--http-port", str(slot_http)]
    if game_port is not None:
        # The latency proxy listens on loopback on this host. The asset
        # endpoint stays on the real engine, so the HTTP cache path and
        # the OnDemand HTTP fetch stay direct. Pass endpoint flags directly
        # instead of writing legacy servers.json (refused by 0.3.1+ SQLite).
        return ["--host", "127.0.0.1", "--port", str(game_port), "--asset-host", ENGINE_HOST,
                "--http-port", str(HTTP_PORT)]
    if ENGINE_MODE == "remote" or (not IS_WINDOWS and JOB == "quest" and PROFILE == "local-289q"):
        return ["--host", ENGINE_HOST, "--port", str(GAME_PORT), "--asset-host", ENGINE_HOST,
                "--http-port", str(HTTP_PORT)]
    return []


def tui_cmd(binary: Path, cell: str, gate: str | None = None,
            game_port: int | None = None, http_port: int | None = None,
            engine_host: str | None = None) -> list[str]:
    cmd = [str(binary), "--profile", launch_profile(),
           *engine_flags(game_port, http_port=http_port, host=engine_host),
           "--engine", str(ENGINE_RUN / "engine"),
           "--catalog", str(CATALOG), "--live", f"script_{cell}"]
    return cmd + [gate] if gate else cmd


def run_tui(cmd: list[str], env: dict, cwd: Path, stderr_path: Path, cap_s: float
            ) -> tuple[int, bool, str, bool]:
    """Run tui-play on a pseudo-terminal and keep stderr apart.

    Returns the exit code, cap status, cleaned terminal transcript, and quiet-lock status.
    """
    if IS_WINDOWS:
        return run_tui_conpty(cmd, env, cwd, stderr_path, cap_s)
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 200, 0, 0))
    tty_raw = bytearray()

    def drain() -> None:
        while True:
            try:
                chunk = os.read(master, 65536)
            except OSError:
                return
            if not chunk:
                return
            if len(tty_raw) < 64 << 20:
                tty_raw.extend(chunk)

    started = time.monotonic()
    timed_out = False
    quiet_stopped = False
    with stderr_path.open("wb") as stderr:
        proc = popen_group(cmd, env=env, cwd=cwd, stdin=slave, stdout=slave, stderr=stderr)
        os.close(slave)
        reader = threading.Thread(target=drain, daemon=True)
        reader.start()
        track(proc.pid, lambda: kill_tree(proc.pid, proc))
        try:
            while True:
                try:
                    proc.wait(timeout=0.25)
                    if note_quiet_lock():
                        quiet_stopped = True
                        stop_cell_process(proc.pid, proc)
                    break
                except subprocess.TimeoutExpired:
                    if _stop.is_set():
                        kill_tree(proc.pid, proc)
                        break
                    if note_quiet_lock():
                        quiet_stopped = True
                        stop_cell_process(proc.pid, proc)
                        break
                    if time.monotonic() - started > cap_s:
                        timed_out = True
                        kill_tree(proc.pid, proc)
                        break
        finally:
            untrack(proc.pid)
        proc.wait()
        reader.join(timeout=10)
        os.close(master)
    tty_text = ANSI.sub("", tty_raw.decode("utf-8", "replace")).replace("\r", "")
    return proc.returncode, timed_out, tty_text, quiet_stopped


def run_tui_conpty(cmd: list[str], env: dict, cwd: Path, stderr_path: Path, cap_s: float
                   ) -> tuple[int, bool, str, bool]:
    """Run the Windows TUI on ConPTY and keep stderr in its own file."""
    from winpty import PTY, Backend

    comspec = os.environ.get("COMSPEC", r"C:\Windows\System32\cmd.exe")
    line = subprocess.list2cmdline(cmd) + f' 2>"{stderr_path}"'
    console = PTY(200, 50, backend=Backend.ConPTY)
    block = "\0".join(f"{key}={value}" for key, value in env.items()) + "\0"
    if not console.spawn(comspec, cmdline=f' /d /s /c "{line}"', cwd=str(cwd), env=block):
        raise OSError(f"ConPTY spawn failed: {line}")
    pid = console.pid
    track(pid, lambda: kill_tree(pid))
    chunks: list[str] = []
    size = 0
    started = time.monotonic()
    timed_out = False
    quiet_stopped = False
    try:
        while True:
            chunk = console.read(blocking=False)
            if chunk:
                if size < 64 << 20:
                    chunks.append(chunk)
                    size += len(chunk)
                continue
            if not console.isalive():
                time.sleep(0.5)
                tail = console.read(blocking=False)
                if tail:
                    chunks.append(tail)
                    continue
                break
            if _stop.is_set():
                kill_tree(pid)
                break
            if note_quiet_lock():
                quiet_stopped = True
                stop_cell_process(pid)
                break
            if time.monotonic() - started > cap_s:
                timed_out = True
                kill_tree(pid)
                break
            time.sleep(0.05)
    finally:
        untrack(pid)
    code = console.get_exitstatus()
    tty_text = ANSI.sub("", "".join(chunks)).replace("\r", "")
    return (code if code is not None else -1), timed_out, tty_text, quiet_stopped


def panel_cmd(binary: Path, cell: str, game_port: int | None = None,
              http_port: int | None = None, engine_host: str | None = None) -> list[str]:
    return [str(binary), "--profile", launch_profile(),
            *engine_flags(game_port, http_port=http_port, host=engine_host),
            "--engine", str(ENGINE_RUN / "engine"),
            "--catalog", str(CATALOG), "--live", f"script_{cell}"]


def run_panel(cmd: list[str], env: dict, cwd: Path, stdout_path: Path, stderr_path: Path,
              cap_s: float) -> tuple[int, bool, bool]:
    """Run panel-play and return the exit code, cap status, and quiet-lock status."""
    started = time.monotonic()
    timed_out = False
    quiet_stopped = False
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        proc = popen_group(cmd, env=env, cwd=cwd, stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr)
        track(proc.pid, lambda: kill_tree(proc.pid, proc))
        try:
            while True:
                try:
                    proc.wait(timeout=0.25)
                    if note_quiet_lock():
                        quiet_stopped = True
                        stop_cell_process(proc.pid, proc)
                    break
                except subprocess.TimeoutExpired:
                    if _stop.is_set():
                        kill_tree(proc.pid, proc)
                        break
                    if note_quiet_lock():
                        quiet_stopped = True
                        stop_cell_process(proc.pid, proc)
                        break
                    if time.monotonic() - started > cap_s:
                        timed_out = True
                        kill_tree(proc.pid, proc)
                        break
        finally:
            untrack(proc.pid)
        proc.wait()
    return proc.returncode, timed_out, quiet_stopped


def cells_root(run_dir: Path, frontend: str) -> Path:
    return run_dir / ("cells" if frontend == "tui" else f"{frontend}-cells")


def read_catalog_start_witness(path: Path) -> dict | None:
    """Only one well-formed Start identity can qualify a cell."""
    try:
        with path.open("rb") as handle:
            data = handle.read(4097)
        if len(data) > 4096:
            return None
        witness = json.loads(data)
    except (OSError, UnicodeError, json.JSONDecodeError):
        return None
    if not isinstance(witness, dict) or set(witness) != {"name", "sha256"}:
        return None
    name, sha = witness["name"], witness["sha256"]
    if not isinstance(name, str) or not name or any(c in name for c in "\r\n\t"):
        return None
    return witness if isinstance(sha, str) and re.fullmatch(r"[0-9a-f]{64}", sha) else None


def run_cell(cell: str, frontend: str, binary: Path, run_dir: Path, work: Path, base: CellResult,
             deadline: float, game_port: int | None = None, name_prefix: str | None = None,
             root_name: str | None = None, step: str | None = None,
             http_port: int | None = None, engine_host: str | None = None) -> CellResult:
    result = CellResult(**{**asdict(base), "cell": cell, "frontend": frontend,
                           "renderer": "gpu" if GPU_CELLS.search(cell) else "cpu"})
    cell_dir = (run_dir / root_name / cell) if root_name else cells_root(run_dir, frontend) / cell
    cell_dir.mkdir(parents=True, exist_ok=True)
    if note_quiet_lock():
        result.result, result.reason = "UNAVAILABLE", f"MAC-QUIET: {_quiet_lock_reason}"
        return write_cell(cell_dir, result)
    if cutoff_reached():
        result.result, result.reason = "NOT_RUN", "morning cutoff reached before this cell started"
        return write_cell(cell_dir, result)
    if time.monotonic() >= deadline:
        result.result = "NOT_RUN"
        result.reason = f"{deadline_text(step or frontend)} reached before this cell started"
        return write_cell(cell_dir, result)
    scratch = work / frontend / cell
    home = scratch / "home"
    tmp = scratch / "tmp"
    prefix = name_prefix or (PANEL_NAME_PREFIX if frontend == "panel" else NAME_PREFIX)
    started = time.monotonic()
    result.started = now_iso()
    gate = None
    stdout_name = "tty.log" if frontend == "tui" else "stdout.log"
    quiet_stopped = False
    while True:
        rmtree(scratch)
        home.mkdir(parents=True)
        tmp.mkdir(parents=True)
        cap = min(cell_cap_s(cell), max(1.0, deadline - time.monotonic()))
        cut_by_deadline = cap < cell_cap_s(cell)
        env = cell_env(home, tmp, cell_dir / "evidence", cell, prefix, game_port=game_port)
        env["BOT_LIVE_CATALOG_WITNESS"] = str(scratch / "catalog-start.jsonl")
        if frontend == "tui":
            cmd = isolated_command(tui_cmd(
                binary, cell, gate, game_port=game_port,
                http_port=http_port, engine_host=engine_host,
            ))
            wtext(cell_dir / "command.txt", " ".join(cmd) + "\n")
            exit_code, timed_out, out_text, quiet_stopped = run_tui(
                cmd, env, scratch, cell_dir / "stderr.log", cap)
        else:
            cmd = isolated_command(panel_cmd(
                binary, cell, game_port=game_port,
                http_port=http_port, engine_host=engine_host,
            ))
            wtext(cell_dir / "command.txt", " ".join(cmd) + "\n")
            exit_code, timed_out, quiet_stopped = run_panel(
                cmd, env, scratch, cell_dir / stdout_name, cell_dir / "stderr.log", cap)
            out_text = rtext(cell_dir / stdout_name)
        stderr_text = rtext(cell_dir / "stderr.log")
        if (not quiet_stopped and frontend == "tui" and gate is None and exit_code != 0
                and PAIR_GATE_REFUSAL in stderr_text):
            gate = "--pair-core"
            continue
        break
    result.gate = gate
    result.wall_s = round(time.monotonic() - started, 1)
    result.exit_code = exit_code
    if frontend == "tui":
        wtext(cell_dir / stdout_name, out_text)
    # Logs the frontend writes under its (throwaway) HOME.
    session_text = ""
    bot_dir = home / ".274bot"
    for path in sorted(bot_dir.glob("*.log")) + sorted((bot_dir / "logs").rglob("*")):
        if path.is_file():
            target = cell_dir / "session-logs" / path.relative_to(bot_dir)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, target)
            session_text += rtext(target) + "\n"
    combined = stderr_text + "\n" + session_text + "\n" + out_text
    if quiet_stopped:
        result.result, result.reason = "UNAVAILABLE", f"MAC-QUIET: {_quiet_lock_reason}"
    else:
        receipt = apply_cell_outcome(result, cell, frontend, combined, stderr_text, out_text,
                                     timed_out, cut_by_deadline, cell_cap_s(cell))
        if receipt is not None:
            receipt.pop("catalog_card", None)
            if result.result == "PASS" and exit_code == 0 and not timed_out:
                witness = read_catalog_start_witness(scratch / "catalog-start.jsonl")
                if witness is not None:
                    receipt["catalog_card"] = witness
            wtext(cell_dir / "receipt.json", json.dumps(receipt, indent=1) + "\n")
    rmtree(scratch)
    return write_cell(cell_dir, result)


def cell_row(result: CellResult) -> dict:
    """One cell row as JSON, without the receipt.

    The latency fields join only on latency rows. A zero-latency row keeps
    the exact keys it had before the lane existed, so a night with the lane
    off writes the same summary files as the runner without the lane.
    """
    row = asdict(result)
    row.pop("receipt")
    if result.receipt is not None and "catalog_card" in result.receipt:
        row["catalog_card"] = result.receipt["catalog_card"]
    if row["latency_band"] is None:
        for key in ("latency_band", "latency_rtt_ms", "latency_class"):
            row.pop(key)
    return row


def write_cell(cell_dir: Path, result: CellResult) -> CellResult:
    wtext(cell_dir / "result.json", json.dumps(cell_row(result), indent=1) + "\n")
    return result


def cell_rows(frontend: str, cells: list[str], run_dir: Path, base: CellResult, skips: dict[str, str],
              unavailable: str | None, not_run: str | None,
              root_name: str | None = None) -> tuple[list[CellResult], list[str]]:
    """Rows for cells that do not start (skip, unavailable, not run) and the runnable rest."""
    rows, runnable = [], []
    for cell in cells:
        fixed = {"cell": cell, "frontend": frontend, "renderer": "gpu" if GPU_CELLS.search(cell) else "cpu"}
        if cell in skips:
            row = CellResult(**{**asdict(base), **fixed, "result": "SKIP", "reason": skips[cell]})
        elif unavailable:
            row = CellResult(**{**asdict(base), **fixed, "result": "UNAVAILABLE", "reason": unavailable})
        elif not_run:
            row = CellResult(**{**asdict(base), **fixed, "result": "NOT_RUN", "reason": not_run})
        else:
            runnable.append(cell)
            continue
        cell_dir = (run_dir / root_name / cell) if root_name else cells_root(run_dir, frontend) / cell
        cell_dir.mkdir(parents=True, exist_ok=True)
        rows.append(write_cell(cell_dir, row))
    return rows, runnable



# Coarse longest observed cell times in validated completed nightly archives
# through 2026-11-26. These seed heavy-first scheduling; unknown cells retain
# catalog order. Refresh the outliers when later profiles materially change.
CELL_RUNTIME_HINTS_S = {
    "panel": {
        "jive_kbd": 2553,
        "quester_queue": 2050,
        "jive_kq_four": 1710,
        "jive_dragons": 990,
        "quester_sheep": 910,
        "quester_rune_mysteries": 820,
        "fire_giant_bank": 710,
        "jive_chests": 650,
        "climbing_boots": 645,
        "shop_buyout_nurmof": 600,
        "quester_cook": 560,
        "nav_routes": 550,
        "green_dragon_bank_prepared": 530,
        "green_dragon_bank_default_prepared": 525,
        "fire_giant_bank_prepared": 520,
        "quester_romeo_and_juliet": 500,
        "quester_cook_restart": 490,
        "quester_cook_login": 40,
        "quester_cook_resume": 35,
    },
    "tui": {
        "jive_kbd": 2585,
        "quester_queue": 2030,
        "jive_kq_four": 1430,
        "jive_dragons": 1170,
        "green_dragon_bank_default_prepared": 1080,
        "quester_sheep": 840,
        "quester_rune_mysteries": 830,
        "fire_giant_bank": 770,
        "climbing_boots": 650,
        "shop_buyout_nurmof": 615,
        "nav_routes": 575,
        "fire_giant_camelot_prepared": 560,
        "ardy_fighter_bank": 555,
        "green_dragon_bank": 550,
        "fire_giant_bank_prepared": 550,
        "quester_cook": 540,
        "quester_romeo_and_juliet": 495,
        "quester_cook_restart": 495,
        "quester_cook_login": 47,
        "quester_cook_resume": 40,
    },
}


def schedule_cells(cells: list[str], frontend: str) -> list[str]:
    """Queue known long cells first without changing coverage or stable fallback order."""
    hints = CELL_RUNTIME_HINTS_S.get(frontend, {})
    return sorted(cells, key=lambda cell: -hints.get(cell, 0))


def run_cells(frontend: str, binary: Path, cells: list[str], run_dir: Path, work: Path, base: CellResult,
              parallel: int, deadline: float, branch: str, label: str | None = None,
              game_port: int | None = None, name_prefix: str | None = None,
              root_name: str | None = None, step: str | None = None,
              engine_slots: list[tuple[str, int, int]] | None = None) -> list[CellResult]:
    results = []
    label = label or frontend
    slots = list(ENGINE_SLOTS) if (engine_slots is None and game_port is None) else list(engine_slots or ())
    effective_parallel = min(parallel, len(slots)) if slots else parallel
    if slots:
        log(f"{branch}: {label}: running {len(cells)} cells, {effective_parallel} in parallel across {len(slots)} engine slots")
    else:
        log(f"{branch}: {label}: running {len(cells)} cells, {effective_parallel} in parallel")

    def not_run_at_cutoff(cell: str) -> CellResult:
        row = CellResult(**{
            **asdict(base), "cell": cell, "frontend": frontend,
            "renderer": "gpu" if GPU_CELLS.search(cell) else "cpu",
            "result": "NOT_RUN", "reason": "morning cutoff reached before this cell started",
        })
        cell_dir = (run_dir / root_name / cell) if root_name else cells_root(run_dir, frontend) / cell
        cell_dir.mkdir(parents=True, exist_ok=True)
        return write_cell(cell_dir, row)

    pending: dict[concurrent.futures.Future, tuple[str, tuple[str, int, int] | None]] = {}
    free_slots: list[tuple[str, int, int]] = list(slots)
    remaining = iter(schedule_cells(cells, frontend))
    exhausted = False
    stopped = False
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, effective_parallel)) as pool:
        while pending or not exhausted:
            while not stopped and not exhausted and len(pending) < effective_parallel:
                try:
                    cell = next(remaining)
                except StopIteration:
                    exhausted = True
                    break
                if cutoff_reached():
                    stopped = True
                    log(f"{branch}: {label}: morning cutoff reached; remaining cells will not start")
                    results.append(not_run_at_cutoff(cell))
                    results.extend(not_run_at_cutoff(rest) for rest in remaining)
                    exhausted = True
                    break
                leased = free_slots.pop(0) if free_slots else None
                call_kwargs: dict[str, object] = {
                    "game_port": leased[1] if leased is not None else game_port,
                    "name_prefix": name_prefix,
                    "root_name": root_name,
                    "step": step,
                }
                if leased is not None:
                    call_kwargs["http_port"] = leased[2]
                    call_kwargs["engine_host"] = leased[0]
                pending[pool.submit(
                    run_cell, cell, frontend, binary, run_dir, work, base, deadline,
                    **call_kwargs,
                )] = (cell, leased)
            if not pending:
                break
            completed, _ = concurrent.futures.wait(
                pending, return_when=concurrent.futures.FIRST_COMPLETED
            )
            for future in completed:
                _cell, leased = pending.pop(future)
                if leased is not None:
                    free_slots.append(leased)
                outcome = future.result()
                results.append(outcome)
                log(f"{branch}: {label}: {outcome.cell} {outcome.result} ({fmt_s(outcome.wall_s)})")
    return results


# ---------------------------------------------------------------- latency lane


def band_name(rtt_ms: int) -> str:
    return f"rtt{rtt_ms}"


def latency_prefix(base: str, rtt_ms: int) -> str:
    """The account name prefix for one band.

    The mint accepts a prefix of 1 to 4 characters
    (`crates/host-play/src/play_bootstrap.rs`, `parse_live_name_prefix`),
    so the job prefix keeps only the characters the band digits leave:
    `nt` at rtt50 gives `nt50`; `nt` at rtt100 gives `n100`.
    """
    suffix = str(rtt_ms)
    keep = 4 - len(suffix)
    if not base or keep < 1:
        raise ValueError(f"cannot build a latency prefix from {base!r} and band {rtt_ms}")
    return base[:keep] + suffix


def classify_latency(zero: str | None, band: str, *, proxy_unavailable: bool = False) -> str:
    """The script-computed class of one band row against its zero row.

    `proxy_unavailable` wins over every other rule: the lane failed, not
    the product. A latency defect needs a zero PASS on the same night,
    commit, platform and frontend, and a band FAIL, TIMEOUT or ERROR.
    """
    if proxy_unavailable:
        return "proxy-unavailable"
    if zero is None or zero in ("UNAVAILABLE", "NOT_RUN", "SKIP"):
        return "no-baseline"
    if zero in ("FAIL", "TIMEOUT", "ERROR"):
        return "also-fails-at-0"
    if band == "PASS":
        return "pass"
    if band in ("FAIL", "TIMEOUT", "ERROR"):
        return "latency-defect"
    if band in ("NOT_RUN", "SKIP"):
        return "not-run"
    return "unavailable"  # band UNAVAILABLE for a non-proxy reason


def read_proxy_stats(path: Path) -> list[dict]:
    """Proxy stats records (JSON Lines). A torn last line is skipped."""
    if not path.is_file():
        return []
    records = []
    for line in rtext(path).splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            records.append(json.loads(line))
        except ValueError:
            continue
    return records


def _weighted_median(pairs: list[tuple[float, int]]) -> float | None:
    ordered = sorted(pairs)
    total = sum(weight for _value, weight in ordered)
    if total <= 0:
        return None
    upto = 0
    for value, weight in ordered:
        upto += weight
        if upto >= total / 2:
            return value
    return ordered[-1][0]


def aggregate_proxy_stats(records: list[dict], start_epoch: float | None = None,
                          end_epoch: float | None = None) -> dict:
    """Aggregate the records that opened inside one time window.

    Per-direction p50 and p95 are sample-weighted medians of the
    per-connection values of delayed records only. Direct (byte 15)
    records count toward connections and bytes, never toward queue
    delay. The login value is the median of the byte-14 records.
    """
    selected = [record for record in records
                if (start_epoch is None or record.get("opened_at_epoch", 0) >= start_epoch)
                and (end_epoch is None or record.get("opened_at_epoch", 0) <= end_epoch)]
    connections = {"game_14": 0, "ondemand_15": 0, "other": 0, "none": 0}
    for record in selected:
        first = record.get("first_byte")
        key = "game_14" if first == 14 else "ondemand_15" if first == 15 \
            else "none" if first is None else "other"
        connections[key] += 1

    def direction(field: str) -> dict:
        p50_pairs, p95_pairs, samples = [], [], 0
        for record in selected:
            if record.get("path") != "delayed":
                continue
            summary = record.get(field)
            if not summary:
                continue
            count = int(summary.get("samples", 0))
            samples += count
            p50_pairs.append((float(summary["p50"]), count))
            p95_pairs.append((float(summary["p95"]), count))
        p50, p95 = _weighted_median(p50_pairs), _weighted_median(p95_pairs)
        return {"p50_ms": round(p50, 3) if p50 is not None else None,
                "p95_ms": round(p95, 3) if p95 is not None else None,
                "samples": samples}

    logins = [record["login_first_response_ms"] for record in selected
              if record.get("first_byte") == 14 and record.get("login_first_response_ms") is not None]
    return {
        "records": len(selected),
        "connections": connections,
        "bytes_client_to_server": sum(record.get("bytes_client_to_server", 0) for record in selected),
        "bytes_server_to_client": sum(record.get("bytes_server_to_client", 0) for record in selected),
        "client_to_server": direction("queue_delay_ms_client_to_server"),
        "server_to_client": direction("queue_delay_ms_server_to_client"),
        "login_first_response_ms": round(statistics.median(logins), 3) if logins else None,
    }


def _cell_window(result: CellResult) -> tuple[float, float] | None:
    """The epoch window a started cell ran in.

    `started` carries whole seconds, so the parsed start sits at or
    before the true start. No start slack is needed. The end keeps one
    second for a connection that opens in the cell's last second.
    """
    if result.started is None or result.wall_s is None:
        return None
    try:
        start = dt.datetime.fromisoformat(result.started).timestamp()
    except ValueError:
        return None
    return start, start + result.wall_s + 1.0


def probe_latency_proxy(port: int, timeout: float = 5.0) -> tuple[bool, str]:
    """One probe connection through the proxy, before any cell starts.

    The probe sends the game first byte (14). The proxy then dials the
    engine, which takes as long as its own upstream dial allows (10 s):
    a refused loopback connect alone takes about 2 s on the Windows
    host. A dead engine makes the proxy close the probe once that dial
    fails. A live engine holds the connection while it waits for the
    rest of the login, or answers bytes. Both prove the path works.
    """
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
            sock.sendall(bytes([14]))
            # Wait out the proxy's whole upstream dial. A short wait
            # mistakes a dead upstream for a live engine that holds the
            # connection: on Windows the refusal arrives after ~2 s,
            # past a 1 s wait, so the dead band looked healthy and its
            # cells started pointlessly before the health rule caught it.
            sock.settimeout(10.0)
            try:
                data = sock.recv(1)
            except socket.timeout:
                return True, "the engine holds the probe connection"
            if data == b"":
                return False, "the proxy closed the probe connection; the upstream is unreachable"
            return True, "the engine answered the probe connection"
    except OSError as error:
        return False, f"probe connection failed: {error}"


def stop_latency_proxy(proc: subprocess.Popen) -> None:
    """Stop one recorded proxy process: stdin close, then the tree kill."""
    try:
        if proc.stdin is not None:
            proc.stdin.close()
    except (OSError, ValueError):
        pass
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        kill_tree(proc.pid, proc)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass
    untrack(proc.pid)


def start_latency_proxy(band_dir: Path, one_way_ms: float
                        ) -> tuple[subprocess.Popen | None, int | None, str | None]:
    """Start one band proxy on a free loopback port.

    Return `(process, listen port, error)`. On an error the process is
    already stopped. Health rule part one: no ready file within 10 s, or
    an exited process, means the band never starts a cell.
    """
    band_dir.mkdir(parents=True, exist_ok=True)
    ready = band_dir / "proxy-ready.txt"
    if ready.exists():
        ready.unlink()
    cmd = [sys.executable, str(LATENCY_PROXY), "--listen", "127.0.0.1:0",
           "--upstream", f"{ENGINE_HOST}:{GAME_PORT}", "--delay-ms", str(one_way_ms),
           "--stats", str(band_dir / "proxy-stats.jsonl"), "--ready-file", str(ready)]
    with (band_dir / "proxy.log").open("wb") as proxy_log:
        proc = popen_group(cmd, stdin=subprocess.PIPE, stdout=proxy_log, stderr=proxy_log)
    track(proc.pid, lambda: kill_tree(proc.pid, proc))
    deadline = time.monotonic() + 10.0
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            untrack(proc.pid)
            return None, None, f"the proxy exited with code {proc.returncode}; see proxy.log"
        if ready.is_file():
            try:
                return proc, int(rtext(ready).strip()), None
            except ValueError:
                pass  # a torn ready read; poll again
        time.sleep(0.05)
    stop_latency_proxy(proc)
    return None, None, "the proxy ready file did not appear within 10 s"


def write_latency_json(cell_dir: Path, result: CellResult, *, rtt_ms: int, proxy_info: dict,
                       measured: dict, frontend_sha256: str | None, account_prefix: str) -> None:
    doc = {
        "cell": result.cell,
        "band": result.latency_band,
        "configured_rtt_ms": rtt_ms,
        "configured_one_way_ms": rtt_ms / 2,
        "result": result.result,
        "latency_class": result.latency_class,
        "ticks": result.ticks,
        "proxy": proxy_info,
        "measured": measured,
        "login_first_response_ms": measured.get("login_first_response_ms"),
        "connections": measured.get("connections"),
        "frontend_sha256": frontend_sha256,
        "account_prefix": account_prefix,
    }
    wtext(cell_dir / "latency.json", json.dumps(doc, indent=1) + "\n")


def count_latency_classes(rows: list[CellResult]) -> dict:
    counts = {name: 0 for name in LATENCY_CLASS_ORDER}
    for row in rows:
        counts[row.latency_class] = counts.get(row.latency_class, 0) + 1
    return counts


def latency_counts_text(counts: dict) -> str:
    return ", ".join(f"{name} {counts[name]}" for name in LATENCY_CLASS_ORDER if counts.get(name))


def run_latency_pass(branch: str, binary: Path | None, cells: list[str], bands: list[int],
                     run_dir: Path, work: Path, base: CellResult, skips: dict[str, str],
                     parallel: int, zero: dict[str, CellResult], unavailable: str | None,
                     build_ok: bool) -> tuple[list[CellResult], dict]:
    """Run the latency cells once per band through one proxy per band.

    Return the band rows and the summary `latency` metadata. The pass
    fails closed: a proxy that does not start, does not answer the probe,
    dies during a band, or misses its measured delay band turns the
    affected rows UNAVAILABLE with class `proxy-unavailable`. It never
    turns a proxy failure into a product verdict.
    """
    deadline = step_deadline("latency", time.monotonic())
    proxy_sha = sha256(LATENCY_PROXY) if LATENCY_PROXY.is_file() else None
    frontend_sha = sha256(binary) if binary is not None and binary.is_file() else None
    rows_all: list[CellResult] = []
    band_meta: list[dict] = []

    block_unavailable, block_not_run = unavailable, None
    if note_quiet_lock():
        block_unavailable = f"MAC-QUIET: {_quiet_lock_reason}"
    if not block_unavailable and (not build_ok or binary is None):
        block_not_run = "the build failed; see build.log"
    if not block_unavailable and not block_not_run and REQUIRE_CONSOLE:
        ok, detail, _facts = console_session()
        if not ok:
            block_unavailable = detail
    engine_detail: str | None = None
    engine_started = False
    if not block_unavailable and not block_not_run:
        try:
            ok, detail = engine_start(run_dir)
        except QuietLockError as error:
            ok, detail = False, str(error)
        engine_detail = detail
        if ok:
            engine_started = True
        elif note_quiet_lock():
            block_unavailable = f"MAC-QUIET: {_quiet_lock_reason}"
        elif ENGINE_MODE == "remote":
            block_unavailable = remote_engine_failure(detail)
        else:
            block_not_run = f"engine {detail}"

    try:
        for rtt_ms in bands:
            band = band_name(rtt_ms)
            one_way_ms = rtt_ms / 2
            prefix = latency_prefix(NAME_PREFIX, rtt_ms)
            band_base = CellResult(**{**asdict(base), "latency_band": band, "latency_rtt_ms": rtt_ms})
            root_name = f"cells-latency/{band}"
            band_dir = run_dir / "latency" / band
            proxy_info: dict = {"file": LATENCY_PROXY.name, "sha256": proxy_sha,
                                "listen_port": None, "upstream": f"{ENGINE_HOST}:{GAME_PORT}",
                                "pid": None, "stats": f"latency/{band}/proxy-stats.jsonl"}
            records: list[dict] = []
            cells_started_epoch: float | None = None
            proxy_failed_rows: set[str] = set()
            band_unavailable, band_not_run = block_unavailable, block_not_run
            if not band_unavailable and not band_not_run:
                if note_quiet_lock():
                    band_unavailable = f"MAC-QUIET: {_quiet_lock_reason}"
                elif time.monotonic() >= deadline:
                    band_not_run = f"{deadline_text('latency')} reached before this band started"
            if band_unavailable or band_not_run:
                rows, _runnable = cell_rows("tui", cells, run_dir, band_base, skips,
                                            band_unavailable, band_not_run, root_name=root_name)
            else:
                log(f"{branch}: latency {band}: one-way {one_way_ms:g} ms, prefix {prefix}")
                proc, port, error = start_latency_proxy(band_dir, one_way_ms)
                if error is not None:
                    reason = f"latency proxy unavailable: {error}"
                    rows, _runnable = cell_rows("tui", cells, run_dir, band_base, skips,
                                                reason, None, root_name=root_name)
                    proxy_failed_rows = {row.cell for row in rows}
                else:
                    assert proc is not None and port is not None
                    proxy_info.update(listen_port=port, pid=proc.pid)
                    probe_ok, probe_detail = probe_latency_proxy(port)
                    if not probe_ok:
                        stop_latency_proxy(proc)
                        reason = f"latency proxy unavailable: probe failed: {probe_detail}"
                        rows, _runnable = cell_rows("tui", cells, run_dir, band_base, skips,
                                                    reason, None, root_name=root_name)
                        proxy_failed_rows = {row.cell for row in rows}
                    else:
                        assert binary is not None
                        rows, runnable = cell_rows("tui", cells, run_dir, band_base, skips,
                                                   None, None, root_name=root_name)
                        # Records from this epoch on belong to cells. The
                        # health probe record, opened before it, never
                        # counts toward a cell's measured delay.
                        cells_started_epoch = time.time()
                        if runnable:
                            rows += run_cells("tui", binary, runnable, run_dir,
                                              work / "latency" / band, band_base, parallel,
                                              deadline, branch, label=f"tui {band}",
                                              game_port=port, name_prefix=prefix,
                                              root_name=root_name, step="latency")
                        proxy_died = proc.poll() is not None
                        stop_latency_proxy(proc)
                        records = read_proxy_stats(band_dir / "proxy-stats.jsonl")
                        if proxy_died:
                            for row in rows:
                                if row.result in ("FAIL", "TIMEOUT", "ERROR"):
                                    row.result = "UNAVAILABLE"
                                    row.reason = ("latency proxy died during the band "
                                                  f"(exit {proc.returncode})")
                                    proxy_failed_rows.add(row.cell)
            order = {cell: index for index, cell in enumerate(cells)}
            rows.sort(key=lambda row: order.get(row.cell, len(order)))
            for row in rows:
                window = _cell_window(row)
                if window is not None and cells_started_epoch is not None:
                    window = (max(window[0], cells_started_epoch), window[1])
                measured = (aggregate_proxy_stats(records, window[0], window[1])
                            if window else aggregate_proxy_stats([]))
                if row.started is not None and row.cell not in proxy_failed_rows:
                    # Health rule part two: the measured median queue delay
                    # must sit inside the band. A PASS with no delayed
                    # connection at all cannot prove the band applied.
                    samples = (measured["client_to_server"]["samples"]
                               + measured["server_to_client"]["samples"])
                    p50s = [measured[direction]["p50_ms"]
                            for direction in ("client_to_server", "server_to_client")
                            if measured[direction]["p50_ms"] is not None]
                    off_band = [p50 for p50 in p50s
                                if abs(p50 - one_way_ms) > LATENCY_HEALTH_TOLERANCE_MS]
                    if off_band:
                        row.result = "UNAVAILABLE"
                        row.reason = (f"latency proxy health: measured queue delay p50 "
                                      f"{off_band} ms, configured one-way {one_way_ms:g} ms")
                        proxy_failed_rows.add(row.cell)
                    elif row.result == "PASS" and samples == 0:
                        row.result = "UNAVAILABLE"
                        row.reason = ("latency proxy health: no delayed connection "
                                      "was recorded for this cell")
                        proxy_failed_rows.add(row.cell)
                zero_row = zero.get(row.cell)
                row.latency_class = classify_latency(
                    zero_row.result if zero_row is not None else None, row.result,
                    proxy_unavailable=row.cell in proxy_failed_rows)
                cell_dir = run_dir / root_name / row.cell
                cell_dir.mkdir(parents=True, exist_ok=True)
                write_cell(cell_dir, row)
                write_latency_json(cell_dir, row, rtt_ms=rtt_ms, proxy_info=proxy_info,
                                   measured=measured, frontend_sha256=frontend_sha,
                                   account_prefix=prefix)
            rows_all += rows
            band_meta.append({"band": band, "rtt_ms": rtt_ms, "one_way_ms": one_way_ms,
                              "account_prefix": prefix, "proxy": proxy_info,
                              "measured": aggregate_proxy_stats(records, cells_started_epoch)})
            log(f"{branch}: latency {band}: "
                + latency_counts_text(count_latency_classes(rows)))
    finally:
        if engine_started and ENGINE_MODE == "local":
            engine_stop(run_dir)
    meta = {"proxy": {"file": LATENCY_PROXY.name, "sha256": proxy_sha},
            "branch": LATENCY_BRANCH, "cells_file": LATENCY_CELLS_FILE,
            "report_only": True, "engine": engine_detail, "bands": band_meta}
    return rows_all, meta



# ---------------------------------------------------------------- CI lanes


def lane_asset_env(tree: Path | None = None, *, require_generated: bool = True) -> dict:
    """Return local test inputs, choosing assets from the tested tree's format.

    Post-ADR trees use their generated pack and exact local-data roots. Legacy
    trees keep the configured reference fixture and do not receive these roots.
    """
    generated_tree = tree is not None and (tree / "tools/local-data/build.py").is_file()
    if generated_tree:
        pack_path = tree / "target" / "local-data" / "nav" / str(REVISION) / "274bot.navpack"
        if require_generated:
            for output in (pack_path, pack_path.with_suffix(".navflags")):
                if not output.is_file():
                    raise RuntimeError(f"local-data generator omitted required output: {output}")
        pack = str(pack_path)
    else:
        pack = str(NAV_FIXTURE)
    env = {
        "NAV_PACK": pack,
        "WORLD_NAV_PACK": pack,
        "NAV_ARRIVAL_PACK": pack,
        "ENGINE_DIR": str(ENGINE_PRISTINE / "engine"),
        "WORLD_ENGINE_DIR": str(ENGINE_PRISTINE / "engine"),
    }
    for source, target in (
        ("NIGHTLY_FROZEN_CATALOG", "RS2B0T"),
        ("NIGHTLY_CATALOGS_ROOT", "RS2B0T_CATALOGS_ROOT"),
        ("NIGHTLY_MULTIWAY_CSV", "BOT_NAV_CONTENT_DIR_MULTIWAY_CSV"),
    ):
        value = os.environ.get(source) or os.environ.get(target)
        if value:
            env[target] = value
    if snapshot_ready():
        env["BOT_NAV_SNAPSHOT_ROOT"] = str(NAV_SNAPSHOT)
    if INSPECT_BASELINE.is_file():
        env["T5W_INSPECT_CAPTURE_BASELINE"] = str(INSPECT_BASELINE)
    if generated_tree:
        inputs = local_data_environment(tree, tree / "target")
        for revision in ("274", "289"):
            for kind in ("ENGINE", "CONTENT"):
                env[f"RS2VM_{kind}_{revision}"] = inputs[f"GAME_DATA_{revision}_{kind}"]
        env["ISOLATED_289_ENGINE_DIR"] = inputs["GAME_DATA_289_ENGINE"]
        env["ISOLATED_289_CONTENT_DIR"] = inputs["GAME_DATA_289_CONTENT"]
        bun = os.environ.get("BUN_EXECUTABLE") or shutil.which("bun")
        if not bun:
            raise RuntimeError("missing local-data input RS2VM_BUN: no Bun executable is configured")
        bun_path = Path(bun).expanduser().resolve()
        if not bun_path.is_file():
            raise RuntimeError(f"missing local-data input RS2VM_BUN: {bun_path}")
        env["RS2VM_BUN"] = str(bun_path)
    return env


def seed_lane_home(home: Path, snapshot_root: Path | None = None, fallback_root: Path | None = None) -> int:
    """Copy decoded cache snapshots into one lane HOME. Return the count.

    The client tests read `$HOME/.274bot/unpack/<cache hash>`. The first
    source is the nightly snapshot folder. The build step creates that
    folder after the lanes step on a new host. The fallback then copies
    the 16-hex folders from the runner user's own `unpack-289`, as the
    Linux merge-check script seeds its test homes. Each copy is private.
    """
    if snapshot_root is None:
        snapshot_root = NAV_SNAPSHOT
    if fallback_root is None:
        fallback_root = Path.home() / ".274bot" / "unpack-289"
    unpack = home / ".274bot" / "unpack"
    copied = 0
    for snapshot in sorted(snapshot_root.glob("*/versionlist")):
        shutil.copytree(snapshot.parent, unpack / snapshot.parent.name)
        copied += 1
    if copied == 0 and fallback_root.is_dir():
        for snapshot in sorted(fallback_root.iterdir()):
            if snapshot.is_dir() and re.fullmatch(r"[0-9a-f]{16}", snapshot.name):
                shutil.copytree(snapshot, unpack / snapshot.name)
                copied += 1
    return copied


def lane_list(tree: Path | None, *, require_generated: bool = True) -> list[tuple[str, list[str], dict]]:
    """The Windows platform gate's lane set (gate.ps1), run with the GPU on.

    `test-panel-memory` runs every panel target, including the `ime_frame`
    integration test that needs an interactive desktop (the console session).
    `cargo fmt` runs per crate: a workspace-root fmt hits OS error 206 on Windows.
    """
    vendor = ["--manifest-path", "vendor/fr-client-rust/Cargo.toml"]
    assets = lane_asset_env(tree, require_generated=require_generated)
    # The runner follows dev, but a night also tests release branches
    # that predate the S1 script-js split. The script-load lane must
    # name the crate the tested tree has: script-js after S1, or
    # script with its load feature before it. No tree (rows for a
    # night that never got sources) keeps the current layout.
    if tree is None or (tree / "crates" / "script-js" / "Cargo.toml").is_file():
        script_load = ["test", "--locked", "-p", "script-js", "--tests", "--no-fail-fast"]
    else:
        script_load = ["test", "--locked", "-p", "script", "--features", "load", "--tests",
                       "--no-fail-fast"]
    lanes = [
        ("build", ["build", "--locked", "--workspace", "--all-targets", "--features", GATE_FEATURES], {}),
        ("build-vendor", ["build", "--locked", *vendor, "--workspace"], {}),
        ("clippy", ["clippy", "--locked", "--workspace", "--all-targets", "--features", GATE_FEATURES,
                    "--", "-D", "warnings"], {}),
        ("clippy-vendor", ["clippy", "--locked", *vendor, "--workspace", "--all-targets", "--", "-D", "warnings"], {}),
        ("test-workspace", ["test", "--locked", "--workspace", "--no-fail-fast"], assets),
        ("test-vendor", ["test", "--locked", *vendor, "--workspace", "--no-fail-fast"], assets),
        ("test-script-load", script_load, assets),
        ("test-script-no-default", ["test", "--locked", "-p", "script", "--no-default-features",
                                    "--no-fail-fast"], assets),
        ("test-host-play-memory", ["test", "--locked", "-p", "host-play", "--features", "memory-profile",
                                   "--no-fail-fast"], assets),
        ("test-host-play-memory-no-alloc", ["test", "--locked", "-p", "host-play", "--features",
                                            "memory-profile-no-alloc", "--lib", "--no-fail-fast"], assets),
        ("test-host-performance", ["test", "--locked", "-p", "host", "--features", "performance-profile",
                                   "--no-fail-fast"], assets),
        ("test-panel-memory", ["test", "--locked", "-p", "panel", "--features", "memory-profile",
                               "--no-fail-fast"], assets),
        ("test-panel-render-diagnostics", ["test", "--locked", "-p", "panel", "--features",
                                           "render-diagnostics", "--lib", "--no-fail-fast"], assets),
        ("test-tui-memory", ["test", "--locked", "-p", "tui", "--features", "memory-profile", "--no-fail-fast"], assets),
    ]
    if tree is not None:
        for manifest in sorted(tree.glob("crates/*/Cargo.toml")):
            lanes.append((f"fmt-{manifest.parent.name}", ["fmt", "--manifest-path", str(manifest), "--", "--check"], {}))
        for manifest in sorted(tree.glob("vendor/fr-client-rust/crates/*/Cargo.toml")):
            lanes.append((f"fmt-vendor-{manifest.parent.name}",
                          ["fmt", "--manifest-path", str(manifest), "--", "--check"], {}))
    return lanes


def lane_env(home: Path, tmp: Path, target: Path, extra: dict) -> dict:
    env = dict(os.environ)
    for name in ("NAV_PACK", "WORLD_NAV_PACK", "NAV_ARRIVAL_PACK", "ENGINE_DIR", "WORLD_ENGINE_DIR", "LIVE",
                 "BOT_NAV_SNAPSHOT_ROOT", "T5W_INSPECT_CAPTURE_BASELINE", "T5W_INSPECT_CAPTURE_OUT", "SKIP_GPU",
                 "BOT_CPU", "CARGO_TARGET_DIR", "QUESTER_TICK_MS", "ISOHOME_DIR"):
        env.pop(name, None)
    env.update(private_dirs(home, tmp))
    env.update(CARGO_TARGET_DIR=str(target), SCCACHE_DIR=str(ROOT / "sccache"),
               BOT_NAV_BUILD="skip", CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0",
               CARGO_TERM_COLOR="never", **extra)
    if ISOHOME:
        env["ISOHOME_DIR"] = str(home)
    return env


def run_lane(name: str, args: list[str], extra: dict, tree: Path, target: Path, run_dir: Path, work: Path,
             base: LaneResult, deadline: float) -> LaneResult:
    result = LaneResult(**{**asdict(base), "lane": name, "command": "cargo " + " ".join(args)})
    lane_dir = run_dir / "lanes" / name
    lane_dir.mkdir(parents=True, exist_ok=True)
    if _stop.is_set():
        result.result, result.reason = "NOT_RUN", "run interrupted before this lane started"
        return write_lane(lane_dir, result)
    if note_quiet_lock():
        result.result, result.reason = "NOT_RUN", _quiet_lock_reason
        return write_lane(lane_dir, result)
    if time.monotonic() >= deadline:
        result.result = "NOT_RUN"
        result.reason = f"{deadline_text('lanes')} reached before this lane started"
        return write_lane(lane_dir, result)
    scratch = work / "lanes" / name
    rmtree(scratch)
    home, tmp = scratch / "home", scratch / "tmp"
    tmp.mkdir(parents=True)
    # The decoded snapshot the client tests unpack against, as a private copy.
    seed_lane_home(home)
    home.mkdir(parents=True, exist_ok=True)
    cargo_log = lane_dir / "cargo.log"
    result.started = now_iso()
    started = time.monotonic()
    timed_out = False
    exit_code = None
    try:
        exit_code = run(["cargo", *args], cwd=tree, env=lane_env(home, tmp, target, extra), log_to=cargo_log,
                        check=False, timeout=max(1.0, deadline - time.monotonic())).returncode
    except QuietLockError as error:
        result.result, result.reason = "NOT_RUN", str(error)
    except subprocess.TimeoutExpired:
        timed_out = True
    result.wall_s = round(time.monotonic() - started, 1)
    result.exit_code = exit_code
    text = rtext(cargo_log)
    sums = [tuple(int(n) for n in match) for match in TEST_RESULT.findall(text)]
    if sums:
        result.tests = {"passed": sum(s[0] for s in sums), "failed": sum(s[1] for s in sums),
                        "ignored": sum(s[2] for s in sums)}
    result.failed_tests = TEST_FAILED.findall(text)[:100]
    if timed_out:
        result.result = "TIMEOUT"
        result.first_failure = "lanes step deadline reached while this lane ran"
    elif note_quiet_lock():
        result.result, result.reason = "NOT_RUN", _quiet_lock_reason
    elif _stop.is_set():
        result.result, result.reason = "NOT_RUN", "run interrupted while this lane ran"
    else:
        result.result = "PASS" if exit_code == 0 else "FAIL"
        if result.result == "FAIL":
            errors = [line for line in text.splitlines() if line.startswith(("error", "Error"))]
            result.first_failure = (f"{len(result.failed_tests)} failed test(s): {', '.join(result.failed_tests[:5])}"
                                    if result.failed_tests else (errors[0][:400] if errors else first_failure_line(text)))
    rmtree(scratch)
    return write_lane(lane_dir, result)


def write_lane(lane_dir: Path, result: LaneResult) -> LaneResult:
    wtext(lane_dir / "result.json", json.dumps(asdict(result), indent=1) + "\n")
    return result


def run_lanes(tree: Path, run_dir: Path, work: Path, base: LaneResult, deadline: float, branch: str,
              only: list[str] | None) -> list[LaneResult]:
    target = ROOT / "target" / f"{slug(branch)}-ci"
    results = []
    for name, args, extra in lane_list(tree, require_generated=True):
        if only and name not in only:
            continue
        lane_dir = run_dir / "lanes" / name
        if cutoff_reached():
            outcome = write_lane(lane_dir, LaneResult(**{
                **asdict(base), "lane": name, "result": "NOT_RUN",
                "command": "cargo " + " ".join(args),
                "reason": "morning cutoff reached before this lane started",
            }))
            log(f"{branch}: lanes: morning cutoff reached before {name}; lane not started")
        else:
            outcome = run_lane(name, args, extra, tree, target, run_dir, work, base, deadline)
        results.append(outcome)
        log(f"{branch}: lanes: {name} {outcome.result} ({fmt_s(outcome.wall_s)})")
    return results


# ---------------------------------------------------------------- summary


ORDER = ["FAIL", "TIMEOUT", "ERROR", "UNAVAILABLE", "NOT_RUN", "SKIP", "PASS"]


def count(rows) -> dict:
    counts = {key: 0 for key in ORDER}
    for row in rows:
        counts[row.result] = counts.get(row.result, 0) + 1
    return counts


def counts_text(counts: dict) -> str:
    return ", ".join(f"{key} {counts[key]}" for key in ORDER if counts.get(key))


def md_cell_table(results: list[CellResult]) -> list[str]:
    md = ["| Cell | Result | Ticks | Wall | First failure line / reason | Commit |",
          "|---|---|---:|---:|---|---|"]
    for result in sorted(results, key=lambda r: (ORDER.index(r.result), r.cell)):
        note = result.first_failure or result.reason or ""
        if result.gate:
            note = f"[{result.gate}] {note}".strip()
        if result.renderer == "gpu":
            note = f"[gpu] {note}".strip()
        note = note.replace("|", "\\|").replace("\n", " ")
        md.append(f"| `{result.cell}` | {result.result} | {result.ticks if result.ticks is not None else ''}"
                  f" | {fmt_s(result.wall_s) if result.wall_s is not None else ''} | {note} | `{result.commit}` |")
    return md


def md_latency_matrix(results: list[CellResult], latency_rows: list[CellResult]) -> list[str]:
    """The cell-by-band matrix for `summary.md`.

    One row per cell. `rtt0` is the main run of the same night. The class
    is the worst class across the bands, in `LATENCY_CLASS_ORDER`. Rows
    sort with `latency-defect` first, then `also-fails-at-0`, then the
    rest by cell name.
    """
    zero = {row.cell: row for row in results}
    bands = sorted({row.latency_rtt_ms for row in latency_rows if row.latency_rtt_ms is not None})
    by_cell: dict[str, dict[int, CellResult]] = {}
    for row in latency_rows:
        if row.latency_rtt_ms is not None:
            by_cell.setdefault(row.cell, {})[row.latency_rtt_ms] = row

    def worst_class(cell: str) -> str:
        classes = [row.latency_class or "" for row in by_cell[cell].values()]
        return min(classes, key=lambda name: LATENCY_CLASS_ORDER.index(name)
                   if name in LATENCY_CLASS_ORDER else len(LATENCY_CLASS_ORDER))

    def sort_key(cell: str) -> tuple[int, str]:
        rank = {"latency-defect": 0, "also-fails-at-0": 1}.get(worst_class(cell), 2)
        return rank, cell

    top = bands[-1] if bands else 0
    md = ["| Cell | rtt0 | " + " | ".join(f"rtt{band}" for band in bands)
          + f" | Class | Ticks 0→{top} |",
          "|---|---|" + "---|" * len(bands) + "---|---|"]
    for cell in sorted(by_cell, key=sort_key):
        zero_row = zero.get(cell)
        top_row = by_cell[cell].get(top)
        ticks = (f"{zero_row.ticks if zero_row is not None and zero_row.ticks is not None else '-'}"
                 f"→{top_row.ticks if top_row is not None and top_row.ticks is not None else '-'}")
        band_cells = " | ".join(by_cell[cell][band].result if band in by_cell[cell] else "-"
                                 for band in bands)
        md.append(f"| `{cell}` | {zero_row.result if zero_row is not None else '-'} | {band_cells} "
                  f"| {worst_class(cell)} | {ticks} |")
    return md


def write_summary(run_dir: Path, meta: dict, lanes: list[LaneResult], panel: list[CellResult],
                  results: list[CellResult], latency_rows: list[CellResult] | None = None) -> None:
    counts = count(results)
    summary = dict(meta, counts=counts, cells=[cell_row(row) for row in results])
    if "lanes" in meta["steps"]:
        summary["lane_counts"] = count(lanes)
        summary["lanes"] = [asdict(row) for row in lanes]
    if "panel" in meta["steps"]:
        summary["panel_counts"] = count(panel)
        summary["panel_cells"] = [cell_row(row) for row in panel]
    if latency_rows:
        # The main counts describe the zero run only. Band rows never
        # join them, so night-to-night readers keep their comparison.
        summary["latency_counts"] = count_latency_classes(latency_rows)
        summary["latency_cells"] = [cell_row(row) for row in latency_rows]
    wtext(run_dir / "summary.json", json.dumps(summary, indent=1) + "\n")

    md = [
        f"# Nightly {meta['run']}",
        "",
        f"- Job `{meta['job']}`",
        f"- Branch `{meta['branch']}` at `{meta['commit_full']}` (revision {meta['revision']}"
        + (f", cells from `{meta['cells_file']}`" if meta.get("cells_file") else "") + ")",
        f"- Platform {meta['platform']} ({meta['os']}, host {meta['host']})",
        f"- Started {meta['started']}, finished {meta['finished']}, wall {fmt_s(meta['wall_s'])}",
        f"- Build: {'FAILED' if not meta['build']['ok'] else 'ok' if meta['build'].get('ran', True) else 'not run'}"
        f" ({fmt_s(meta['build']['wall_s'])})"
        + (f": {meta['build']['error']}" if meta['build'].get('error') else ""),
        f"- Engine: {meta['engine']['status']}; catalog `{meta['catalog_commit']}`; "
        f"{meta['parallel']} cells in parallel; outer cap {meta['cell_cap_s']} s",
        f"- Engine commits: {engine_commits_text(meta['engine'].get('commits'))}",
    ]
    if meta.get("status"):
        md.append(f"- Status: {meta['status']}")
    if meta.get("unchanged_from"):
        md.append(f"- Earlier complete run: `{meta['unchanged_from']}`")
    md.append(f"- Branch list: {branch_list_text(meta.get('branch_list') or {})}")
    md.append(f"- Runner self-update: {self_update_text(meta.get('self_update') or {})}")
    md.append("- " + api_drift_md_line(
        meta.get("rs2b0t_api") or {"status": "unavailable", "reason": "not checked"}))
    if meta.get("quiet_lock"):
        md.append(f"- Quiet lock stopped further work: `{meta['quiet_lock']}`")
    if meta.get("session"):
        md.append(f"- Session: {meta['session']['status']}")
    for name, step in meta["steps"].items():
        if name == "tui" and len(meta["steps"]) == 1:
            continue
        md.append(f"- Step `{name}`: {step['status']}, deadline {step['deadline_s']} s"
                  + (f", wall {fmt_s(step.get('wall_s'))}" if step.get("wall_s") is not None else ""))
    if "lanes" in meta["steps"]:
        md.append("- Lane counts: " + counts_text(summary["lane_counts"]))
    if "panel" in meta["steps"]:
        md.append("- Panel cell counts: " + counts_text(summary["panel_counts"]))
    md += [("- Counts: " if len(meta["steps"]) == 1 else "- TUI cell counts: ") + counts_text(counts)]
    if latency_rows:
        md.append("- Latency counts: " + latency_counts_text(summary["latency_counts"]))
    md.append("")
    if meta.get("interrupted"):
        md += ["**Run interrupted** before every cell finished.", ""]
    if "lanes" in meta["steps"]:
        md += ["## CI lanes", "", "| Lane | Result | Tests (pass/fail/ignored) | Wall | First failure / reason |",
               "|---|---|---|---:|---|"]
        for lane in lanes:
            tests = (f"{lane.tests['passed']}/{lane.tests['failed']}/{lane.tests['ignored']}"
                     if lane.tests else "")
            note = (lane.first_failure or lane.reason or "").replace("|", "\\|").replace("\n", " ")
            md.append(f"| `{lane.lane}` | {lane.result} | {tests} | "
                      f"{fmt_s(lane.wall_s) if lane.wall_s is not None else ''} | {note} |")
        md.append("")
    if "panel" in meta["steps"]:
        md += ["## panel-play cells", ""] + md_cell_table(panel) + [""]
    if len(meta["steps"]) > 1:
        md += ["## tui-play cells", ""]
    md += md_cell_table(results)
    if latency_rows:
        proxy_sha = (meta.get("latency") or {}).get("proxy", {}).get("sha256")
        md += ["", "## Latency lane (tui, dev only, report-only)", "",
               f"Proxy `latency_proxy.py` sha256 `{proxy_sha}`. Bands are RTT in ms. "
               "Zero (`rtt0`) is the main run above. The class is the worst band class. "
               "Per-cell detail sits in `cells-latency/<band>/<cell>/latency.json`.", ""]
        md += md_latency_matrix(results, latency_rows)
    wtext(run_dir / "summary.md", "\n".join(md) + "\n")


def fmt_s(seconds: float | None) -> str:
    if seconds is None:
        return "-"
    seconds = int(round(seconds))
    hours, rest = divmod(seconds, 3600)
    minutes, secs = divmod(rest, 60)
    return f"{hours}h{minutes:02d}m{secs:02d}s" if hours else f"{minutes}m{secs:02d}s"


# ---------------------------------------------------------------- one branch


def run_dir_for(branch: str, commit: str, date: dt.date | None = None) -> Path:
    day = date or now().date()
    base = f"{day:%Y-%m-%d}-{slug(branch)}-{commit}{RUN_SUFFIX}"
    candidate = runs_root() / base
    attempt = 2
    while candidate.exists():
        candidate = runs_root() / f"{base}-r{attempt}"
        attempt += 1
    return candidate


UNCHANGED_RUN_ENV = "NIGHTLY_RERUN_UNCHANGED"
UNCHANGED_MATCH_FIELDS = (
    "job", "branch", "commit", "commit_full", "revision", "cells_file",
    "branch_list", "self_update", "platform", "os", "host", "catalog_commit",
    "runner_commit", "profile", "parallel", "cell_cap_s", "cell_caps_s",
    "run_deadline_s",
)
TERMINAL_CELL_RESULTS = frozenset({"PASS", "FAIL", "ERROR", "TIMEOUT", "SKIP", "UNAVAILABLE"})
TERMINAL_LANE_RESULTS = frozenset({"PASS", "FAIL", "ERROR", "TIMEOUT", "UNAVAILABLE"})
LOCAL_ENGINE_STATUS = "fresh copy started, stopped after the run"


def engine_source() -> str:
    if ENGINE_MODE == "local":
        return f"{ENGINE_PRISTINE} ({REVISION} engine copy, fresh DB)"
    return (f"{ENGINE_LABEL} (running, shared; never started or stopped), "
            f"{ENGINE_HOST}:{GAME_PORT}/{HTTP_PORT}; client data from {ENGINE_PRISTINE}")

def git_worktree_identity(root: Path) -> dict[str, object] | None:
    """Identify the committed and dirty source state of one Git-backed tree."""
    try:
        repo_root_text = run(
            git_cmd("-C", str(root), "rev-parse", "--show-toplevel"), env=git_env()
        ).stdout.strip()
        head = run(
            git_cmd("-C", str(root), "rev-parse", "--verify", "HEAD^{commit}"),
            env=git_env(),
        ).stdout.strip()
        status = run(
            git_cmd("-C", str(root), "status", "--porcelain=v1", "--untracked-files=all", "-z"),
            env=git_env(),
        ).stdout
        patch = run(
            git_cmd("-C", str(root), "diff", "--no-ext-diff", "--no-textconv",
                    "--no-color", "--binary", "HEAD"),
            env=git_env(),
        ).stdout
        untracked = run(
            git_cmd("-C", str(root), "ls-files", "--others", "--exclude-standard",
                    "-z", "--full-name"),
            env=git_env(),
        ).stdout
        if not repo_root_text or not re.fullmatch(r"[0-9a-f]{40,64}", head):
            return None
        repo_root = Path(repo_root_text)
        digest = hashlib.sha256()
        digest.update(head.encode("ascii"))
        digest.update(b"\0")
        digest.update(status.encode("utf-8"))
        digest.update(b"\0")
        digest.update(patch.encode("utf-8"))
        for name in untracked.split("\0"):
            if not name:
                continue
            path = repo_root / name
            if path.is_symlink():
                contents = os.fsencode(os.readlink(path))
            elif path.is_file():
                contents = path.read_bytes()
            else:
                return None
            digest.update(b"\0")
            digest.update(os.fsencode(name))
            digest.update(b"\0")
            digest.update(hashlib.sha256(contents).digest())
        return {"head": head, "dirty": bool(status), "worktree_sha256": digest.hexdigest()}
    except (OSError, subprocess.SubprocessError, UnicodeError, ValueError):
        return None


def catalog_proof_identity(root: Path) -> dict | None:
    """Bind a clean Git catalog to the release tool's src/bot/scripts digest."""
    try:
        def git(*args: str) -> str:
            return run(git_cmd("-C", str(root), *args), env=git_env(), timeout=5).stdout

        top = git("rev-parse", "--show-toplevel").strip()
        commit = git("rev-parse", "--verify", "HEAD^{commit}").strip()
        if (not top or Path(top).resolve() != root.resolve()
                or not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", commit)
                or git("status", "--porcelain=v1", "--untracked-files=all", "-z")):
            return None
        scripts = root.resolve() / "src" / "bot" / "scripts"
        if scripts.resolve(strict=True) != scripts:
            return None
        # Match catalog_scripts_digest in tools/release/release.py.
        files = []
        dirs = [scripts]
        total = 0
        for directory in dirs:
            with os.scandir(directory) as entries:
                for entry in entries:
                    info = entry.stat(follow_symlinks=False)
                    if getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                        return None
                    path = Path(entry.path)
                    if stat.S_ISDIR(info.st_mode):
                        dirs.append(path)
                    elif stat.S_ISREG(info.st_mode) and info.st_size <= 256 * (1 << 20):
                        total += info.st_size
                        files.append((path.relative_to(scripts), info.st_size))
                    else:
                        return None
                    if len(dirs) > 20_000 or len(files) > 20_000 or total > 1 << 30:
                        return None
        if not files:
            return None
        digest = hashlib.sha256()
        for relative, size in sorted(files, key=lambda row: row[0].parts):
            digest.update(relative.as_posix().encode("utf-8"))
            digest.update(b"\0")
            with (scripts / relative).open("rb") as handle:
                remaining = size
                for chunk in iter(lambda: handle.read(min(remaining + 1, 1 << 20)), b""):
                    remaining -= len(chunk)
                    if remaining < 0:
                        return None
                    digest.update(chunk)
                if remaining != 0:
                    return None
            digest.update(b"\0")
        return {"commit": commit, "clean": True, "sha256": digest.hexdigest()}
    except (OSError, RuntimeError, subprocess.SubprocessError, UnicodeError):
        return None


def local_engine_identity() -> dict[str, dict[str, object]] | None:
    """Identify both source roots copied into a local engine instance."""
    engine = git_worktree_identity(ENGINE_PRISTINE / "engine")
    content = git_worktree_identity(ENGINE_PRISTINE / "content")
    if engine is None or content is None:
        return None
    return {"engine": engine, "content": content}


def engine_commits(local_identity: dict | None) -> dict[str, object] | None:
    """Name the engine and content commits: the local git heads when the identity names them,
    else the dispatcher's NIGHTLY_ENGINE_COMMITS; None when neither names them."""
    parts = [local_identity.get(name) if local_identity else None for name in ("engine", "content")]
    if all(isinstance(part, dict) and isinstance(part.get("head"), str) for part in parts):
        return {"engine": parts[0]["head"], "content": parts[1]["head"]}
    return parse_engine_commits(ENGINE_COMMITS_RAW)


def parse_engine_commits(raw: str) -> dict[str, object] | None:
    """Accept {"engine": <40 hex>, "content": <40 hex>}, with "same_repository": true only when
    both name the same commit; anything else is logged and ignored."""
    if not raw:
        return None
    try:
        value = json.loads(raw)
    except ValueError:
        value = None
    if (not isinstance(value, dict)
            or set(value) not in ({"engine", "content"}, {"engine", "content", "same_repository"})
            or not all(isinstance(value[key], str)
                       and re.fullmatch(r"[0-9a-f]{40}", value[key]) for key in ("engine", "content"))
            or ("same_repository" in value
                and (value["same_repository"] is not True or value["engine"] != value["content"]))):
        log(f"NIGHTLY_ENGINE_COMMITS ignored: expected {{\"engine\": sha, \"content\": sha}}, got {raw!r}")
        return None
    commits: dict[str, object] = {"engine": value["engine"], "content": value["content"]}
    if "same_repository" in value:
        commits["same_repository"] = True
    return commits


def engine_commits_text(commits: dict | None) -> str:
    if not commits:
        return "not recorded"
    text = f"engine `{commits['engine']}`, content `{commits['content']}`"
    return f"{text} (same repository)" if commits.get("same_repository") else text


def engine_summary(status: str, local_identity: dict | None) -> dict:
    summary = dict(status=status, mode=ENGINE_MODE, source=engine_source(),
                   commits=engine_commits(local_identity))
    if ENGINE_MODE == "local":
        summary["identity"] = local_identity
    return summary

def engine_source_identity(source: object) -> str | None:
    """Normalize only the guest-local root, which changes between fresh Tart clones."""
    if not isinstance(source, str):
        return None
    if ENGINE_MODE == "local":
        suffix = f" ({REVISION} engine copy, fresh DB)"
        if not source.endswith(suffix):
            return None
        return f"{Path(source[:-len(suffix)]).name}{suffix}"
    marker = "; client data from "
    prefix, separator, path = source.rpartition(marker)
    if not separator:
        return None
    return f"{prefix}{marker}{Path(path).name}"



def _rows_are_complete(rows: object, expected_cells: list[str], terminal: frozenset[str]) -> bool:
    if not isinstance(rows, list) or len(rows) != len(expected_cells):
        return False
    names = []
    for row in rows:
        if not isinstance(row, dict) or row.get("result") not in terminal:
            return False
        if "step deadline reached" in (
                str(row.get("reason") or "") + " " + str(row.get("first_failure") or "")).lower():
            return False
        names.append(row.get("cell"))
    return names == expected_cells


def _latency_rows_are_complete(summary: dict, cells: list[str], bands: list[int],
                               proxy_sha256: str) -> bool:
    latency = summary.get("latency")
    if not isinstance(latency, dict):
        return False
    proxy = latency.get("proxy")
    if (not isinstance(proxy, dict) or proxy.get("file") != LATENCY_PROXY.name
            or proxy.get("sha256") != proxy_sha256
            or latency.get("branch") != LATENCY_BRANCH
            or latency.get("cells_file") != LATENCY_CELLS_FILE
            or latency.get("report_only") is not True):
        return False
    band_rows = latency.get("bands")
    expected_bands = [(band_name(band), band, band / 2) for band in bands]
    if not isinstance(band_rows, list):
        return False
    observed_bands = [(row.get("band"), row.get("rtt_ms"), row.get("one_way_ms"))
                      for row in band_rows if isinstance(row, dict)]
    if observed_bands != expected_bands:
        return False
    rows = summary.get("latency_cells")
    expected_rows = {(cell, band) for band in bands for cell in cells}
    if not isinstance(rows, list) or len(rows) != len(expected_rows):
        return False
    observed_rows = set()
    for row in rows:
        if not isinstance(row, dict) or row.get("result") not in TERMINAL_CELL_RESULTS:
            return False
        if "step deadline reached" in (
                str(row.get("reason") or "") + " " + str(row.get("first_failure") or "")).lower():
            return False
        observed_rows.add((row.get("cell"), row.get("latency_rtt_ms")))
    return observed_rows == expected_rows


def completed_run_matches(run_dir: Path, summary: dict, expected: dict, selected_cells: list[str],
                          cell_steps: list[str], step_deadlines: dict[str, int],
                          lane_names: list[str] | None, latency_cells: list[str],
                          latency_bands: list[int], latency_proxy_sha256: str | None) -> bool:
    if (not (run_dir / "DONE").is_file() or summary.get("status") == "SKIPPED-UNCHANGED"
            or not selected_cells or not cell_steps):
        return False
    if any(summary.get(key) != expected[key] for key in UNCHANGED_MATCH_FIELDS):
        return False
    if summary.get("catalog_identity") != expected.get("catalog_identity"):
        return False
    build = summary.get("build")
    if not isinstance(build, dict) or build.get("ok") is not True or build.get("ran") is not True:
        return False
    if summary.get("interrupted") is not False or summary.get("quiet_lock"):
        return False
    run_deadline = summary.get("run_deadline_s")
    wall_s = summary.get("wall_s")
    if run_deadline and (not isinstance(wall_s, (int, float)) or wall_s >= run_deadline):
        return False

    steps = summary.get("steps")
    if not isinstance(steps, dict) or set(steps) != set(step_deadlines):
        return False
    for name, deadline_s in step_deadlines.items():
        step = steps.get(name)
        if (not isinstance(step, dict) or step.get("deadline_s") != deadline_s
                or "deadline reached" in str(step.get("status") or "").lower()):
            return False

    for frontend in cell_steps:
        rows = summary.get("panel_cells" if frontend == "panel" else "cells")
        if not _rows_are_complete(rows, selected_cells, TERMINAL_CELL_RESULTS):
            return False
    if lane_names is not None:
        rows = summary.get("lanes")
        if not isinstance(rows, list) or [row.get("lane") for row in rows if isinstance(row, dict)] != lane_names:
            return False
        if any(not isinstance(row, dict) or row.get("result") not in TERMINAL_LANE_RESULTS
               or "deadline reached" in (
                   str(row.get("reason") or "") + " " + str(row.get("first_failure") or "")).lower()
               for row in rows):
            return False
    if latency_bands and (
            latency_proxy_sha256 is None
            or not _latency_rows_are_complete(summary, latency_cells, latency_bands, latency_proxy_sha256)):
        return False
    return True


def find_unchanged_run(expected: dict, selected_cells: list[str], cell_steps: list[str],
                       step_deadlines: dict[str, int], lane_names: list[str] | None,
                       latency_cells: list[str], latency_bands: list[int],
                       local_identity: dict | None) -> tuple[Path, str] | None:
    if env_flag(UNCHANGED_RUN_ENV, False):
        return None
    runner_commit = expected.get("runner_commit")
    if not isinstance(runner_commit, str) or runner_commit in ("", "unknown"):
        log("unchanged-run runner identity unavailable; running the branch")
        return None
    self_update = expected.get("self_update")
    if (not isinstance(self_update, dict) or self_update.get("status") == "unknown"
            or any(self_update.get(field) in (None, "", "unknown") for field in ("from", "to"))):
        log("unchanged-run self-update identity unavailable; running the branch")
        return None
    root = runs_root()
    candidate_roots = [root]
    previous_root = os.environ.get("NIGHTLY_PREVIOUS_RUNS_ROOT")
    if previous_root:
        staged_root = Path(previous_root)
        if staged_root != root:
            candidate_roots.append(staged_root)
    candidates = []
    for candidate_root in candidate_roots:
        try:
            candidates.extend(
                entry for entry in candidate_root.iterdir()
                if entry.is_dir() and not entry.is_symlink()
            )
        except OSError as error:
            if candidate_root == root:
                log(f"unchanged-run search failed at {root}: {error}; running the branch")
                return None
            log(f"staged prior-run search failed ({type(error).__name__}); running the branch")
    candidates.sort(key=lambda entry: entry.name, reverse=True)
    proxy_sha256 = None
    if latency_bands:
        try:
            proxy_sha256 = sha256(LATENCY_PROXY)
        except OSError as error:
            log(f"unchanged-run latency check failed: {error}; running the branch")
            return None
    engine_status = None
    source_identity = engine_source_identity(engine_source())
    if source_identity is None:
        log("unchanged-run engine identity unavailable; running the branch")
        return None
    if ENGINE_MODE == "local" and local_identity is None:
        log("unchanged-run local engine identity unavailable; running the branch")
        return None
    for previous in candidates:
        try:
            summary = json.loads((previous / "summary.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if not isinstance(summary, dict) or not completed_run_matches(
                previous, summary, expected, selected_cells, cell_steps, step_deadlines,
                lane_names, latency_cells, latency_bands, proxy_sha256):
            continue
        engine = summary.get("engine")
        if (not isinstance(engine, dict) or engine.get("mode") != ENGINE_MODE
                or engine_source_identity(engine.get("source")) != source_identity):
            continue
        if ENGINE_MODE == "local" and engine.get("identity") != local_identity:
            continue
        if engine_status is None:
            try:
                engine_status = engine_check()[1] if ENGINE_MODE == "remote" else LOCAL_ENGINE_STATUS
            except Exception as error:
                log(f"unchanged-run engine check failed: {error}; running the branch")
                return None
        if engine.get("status") == engine_status:
            return previous, engine_status
    return None


def write_unchanged_summary(run_dir: Path, expected: dict, selected_cells: list[str],
                            step_deadlines: dict[str, int], previous: Path,
                            engine_status: str, local_identity: dict | None,
                            started: str, started_wall: float, tree: Path | None,
                            session: dict | None) -> Path:
    finished = now_iso()
    meta = dict(
        expected,
        status="SKIPPED-UNCHANGED",
        unchanged_from=previous.name,
        skipped_cells=list(selected_cells),
        run=run_dir.name,
        started=started,
        finished=finished,
        wall_s=round(time.monotonic() - started_wall, 1),
        interrupted=False,
        quiet_lock=None,
        session=session,
        unavailable=None,
        steps={name: {"status": f"skipped: unchanged from {previous.name}",
                      "deadline_s": deadline_s}
               for name, deadline_s in step_deadlines.items()},
        build=dict(ok=True, ran=False, wall_s=0.0, error=None,
                   tui_play_sha256=None, panel_play_sha256=None),
        engine=engine_summary(engine_status, local_identity),
        tree=str(tree) if tree else None,
        rs2b0t_api={"status": "unavailable", "reason": "not checked for unchanged run"},
    )
    write_summary(run_dir, meta, [], [], [])
    write_source_manifest(run_dir)
    wtext(run_dir / "DONE", finished + "\n")
    log(f"{expected['branch']}: SKIPPED-UNCHANGED; using complete run {previous.name}")
    return run_dir


def run_branch(branch: str, parallel: int, only: list[str] | None, only_lanes: list[str] | None,
               unavailable: str | None = None, date: dt.date | None = None,
               summary_only: bool = False, only_exact: bool = False,
               cells_file: str | None = None, latency_bands: list[int] | None = None,
               latency_cells: list[str] | None = None,
               branch_list: dict | None = None, self_update: dict | None = None) -> Path:
    """One branch: sources, the steps in order, summary, DONE.

    `unavailable` writes a complete run where every lane and cell is
    UNAVAILABLE with that reason (nothing is built or started).
    `summary_only` is the logon catch-up for a missed night. It writes
    that same UNAVAILABLE run and does no other work. In particular it
    does not run the disk guard. See the guard call below.
    `only_exact` (a cells file) fails the run when a named cell is not in
    the catalog, instead of running the rest without a word: a committed
    cell list must not shrink silently when a cell is renamed or removed.
    `cells_file` only names that list in the summary.
    `latency_bands` overrides `NIGHTLY_LATENCY_BANDS` for this call; an
    explicit empty list turns the latency lane off. `latency_cells`
    overrides the cells file (`NIGHTLY_LATENCY_CELLS_FILE`).
    """
    ident = platform_id()
    target = ROOT / "target" / slug(branch)
    staging = runs_root() / f".building-{slug(branch)}"
    rmtree(staging)
    staging.mkdir(parents=True)
    started_wall = time.monotonic()
    started = now_iso()
    build_log = staging / "build.log"
    commit_full = commit = "unknown"
    tree: Path | None = None
    build_ok, build_error, binaries = True, None, {}
    build_data_prepared = False
    build_started = time.monotonic()
    steps: dict[str, dict] = {name: {"status": "not started", "deadline_s": STEP_DEADLINE_S[name]}
                              for name in STEPS}
    session = None
    input_unavailable = configured_input_unavailable()
    if unavailable is None:
        unavailable = input_unavailable
    if REQUIRE_CONSOLE and unavailable is None:
        ok, detail, facts = console_session()
        session = {"status": detail, **facts}
        if not ok:
            unavailable = detail
    # The disk guard runs before the sources too, so a full disk cannot fail
    # the clone that the UNAVAILABLE summary needs for its cell list. A
    # summary-only catch-up skips the guard. Catch-up runs in a 30-minute
    # task (windows/install-tasks.ps1). A large removal there could be
    # killed at that limit before the summary exists, and the missed night
    # would leave no record at all. Catch-up builds nothing, so it needs no
    # cleared disk. The next scheduled night runs the guard again, inside
    # its 11-hour task, and removes any over-cap target then.
    if summary_only:
        log(f"{branch}: summary only; the disk guard does not run")
        disk_reason = None
    else:
        disk_reason = guard_disk(branch, ROOT / "target" / f"{slug(branch)}-ci" if "lanes" in STEPS else target)
    if unavailable is None:
        unavailable = disk_reason
    try:
        if FRESH_TREES:
            tree, commit_full, commit = fresh_tree(branch, build_log)
        else:
            tree = tree_path(branch)
            commit_full, commit = update_tree(branch, tree, build_log)
    except (subprocess.SubprocessError, OSError, RuntimeError, IndexError) as error:
        build_ok, build_error = False, f"sources: {error}"
    run_dir = run_dir_for(branch, commit, date)
    staging.rename(run_dir)
    build_log = run_dir / "build.log"
    log(f"{branch}: {commit} -> {run_dir.name}")

    skips = read_skips(HERE / "skip.conf")
    cells: list[str] = []
    try:
        if tree is not None:
            cells = catalog_cells(tree)
    except (OSError, ValueError, RuntimeError) as error:
        build_ok = False
        build_error = (build_error or "") + f"; cell list: {error}"
    if only and only_exact and cells:
        unknown = [cell for cell in only if cell not in cells]
        if unknown:
            build_ok = False
            build_error = (build_error or "") + (
                f"; cell list: {cells_file or 'cells file'} names not in the catalog: "
                + ", ".join(unknown))
    bands_wanted = LATENCY_BANDS if latency_bands is None else latency_bands
    latency_enabled = bool(bands_wanted) and branch == LATENCY_BRANCH and JOB == "main" and "tui" in STEPS
    if bands_wanted and not latency_enabled:
        log(f"{branch}: latency lane does not run here (branch {branch!r} vs {LATENCY_BRANCH!r}, "
            f"job {JOB}, steps {STEPS}); bands {bands_wanted} ignored for this branch")
    latency_names: list[str] = []
    if latency_enabled:
        if latency_cells is not None:
            latency_names = list(latency_cells)
        else:
            latency_path = cells_file_path(None, LATENCY_CELLS_FILE) or (HERE / "cells-latency.conf")
            try:
                latency_names = read_list(latency_path)
            except OSError as error:
                build_ok = False
                build_error = (build_error or "") + f"; latency cells file: {error}"
        if cells and latency_names:
            unknown = [cell for cell in latency_names if cell not in cells]
            if unknown:
                build_ok = False
                build_error = (build_error or "") + (
                    f"; latency cell list: names not in the catalog: " + ", ".join(unknown))
            quest_names = [cell for cell in latency_names if cell.startswith("quester_")]
            if quest_names:
                build_ok = False
                build_error = (build_error or "") + (
                    f"; latency cell list: quest cells stay out of the latency lane: "
                    + ", ".join(quest_names))
        if only:
            # A hand run with --cells narrows the latency set the same way,
            # so the zero baseline and the band rows name the same cells.
            latency_names = [cell for cell in latency_names if cell in only]
    latency_active = latency_enabled and bool(latency_names)
    if latency_enabled and not latency_names:
        log(f"{branch}: latency lane names no cells for this run; it writes no band rows")
    cells = select_job_cells(cells, only, JOB)
    cell_steps = [name for name in STEPS if name in ("panel", "tui")]
    step_deadlines = {name: STEP_DEADLINE_S[name] for name in STEPS}
    if latency_active:
        step_deadlines["latency"] = STEP_DEADLINE_S["latency"]
    branch_list_info = branch_list or {"source": "unknown", "commit": "", "note": ""}
    self_update_info = self_update or {"status": "unknown", "from": "", "to": "", "detail": ""}
    catalog_commit = git_head(CATALOG)
    runner_commit = current_runner_commit()
    expected = dict(
        job=JOB, branch=branch, commit=commit, commit_full=commit_full,
        revision=int(REVISION), cells_file=cells_file,
        branch_list=branch_list_info, self_update=self_update_info,
        **ident,
        catalog_commit=catalog_commit, runner_commit=runner_commit,
        profile=PROFILE, parallel=parallel, cell_cap_s=CELL_CAP_S,
        cell_caps_s=CELL_CAPS_S, run_deadline_s=RUN_DEADLINE_S,
    )
    catalog_before = (catalog_proof_identity(CATALOG)
                      if build_ok and not input_unavailable and cells and cell_steps else None)
    if catalog_before is not None:
        expected["catalog_identity"] = catalog_before
    local_identity = local_engine_identity() if ENGINE_MODE == "local" else None
    lane_names = None
    if "lanes" in STEPS:
        lane_names = [name for name, _, _ in lane_list(tree, require_generated=False)
                      if not only_lanes or name in only_lanes]
    if not input_unavailable and build_ok and tree is not None and cells and cell_steps:
        previous = find_unchanged_run(
            expected, cells, cell_steps, step_deadlines, lane_names,
            latency_names if latency_active else [],
            bands_wanted if latency_active else [],
            local_identity,
        )
        if previous is not None:
            previous_dir, previous_engine_status = previous
            return write_unchanged_summary(
                run_dir, expected, cells, step_deadlines, previous_dir, previous_engine_status,
                local_identity, started, started_wall, tree, session,
            )
    cell_base = CellResult(cell="", result="NOT_RUN", branch=branch, commit=commit, platform=ident["platform"])
    lane_base = LaneResult(lane="", result="NOT_RUN", branch=branch, commit=commit, platform=ident["platform"])
    work = ROOT / "work" / run_dir.name
    lanes: list[LaneResult] = []
    panel: list[CellResult] = []
    results: list[CellResult] = []
    engine_status = "not started"

    def lane_rows(result: str, reason: str) -> list[LaneResult]:
        rows = []
        for name, args, _ in lane_list(tree, require_generated=False):
            if only_lanes and name not in only_lanes:
                continue
            lane_dir = run_dir / "lanes" / name
            lane_dir.mkdir(parents=True, exist_ok=True)
            rows.append(write_lane(lane_dir, LaneResult(**{**asdict(lane_base), "lane": name, "result": result,
                                                          "command": "cargo " + " ".join(args), "reason": reason})))
        return rows

    if "lanes" in STEPS:
        step = steps["lanes"]
        step_start = time.monotonic()
        if cutoff_reached():
            reason = "morning cutoff reached before this lane step"
            lanes, step["status"] = lane_rows("NOT_RUN", reason), f"not run: {reason}"
        elif note_quiet_lock():
            lanes, step["status"] = lane_rows("NOT_RUN", _quiet_lock_reason), f"not run: {_quiet_lock_reason}"
        elif unavailable:
            lanes, step["status"] = lane_rows("UNAVAILABLE", unavailable), f"unavailable: {unavailable}"
        elif tree is None or not build_ok:
            lanes, step["status"] = lane_rows("NOT_RUN", "sources failed; see build.log"), "not run: sources failed"
        else:
            disk_reason = guard_disk(branch, ROOT / "target" / f"{slug(branch)}-ci")
            if disk_reason:
                unavailable = disk_reason
                lanes, step["status"] = lane_rows("UNAVAILABLE", disk_reason), f"unavailable: {disk_reason}"
            else:
                ok, detail, _ = console_session()
                if not ok:
                    lanes, step["status"] = lane_rows("UNAVAILABLE", detail), f"unavailable: {detail}"
                elif note_quiet_lock():
                    lanes, step["status"] = lane_rows("NOT_RUN", _quiet_lock_reason), f"not run: {_quiet_lock_reason}"
                else:
                    try:
                        copy_engine(run_dir)
                    except QuietLockError as error:
                        lanes, step["status"] = lane_rows("NOT_RUN", str(error)), f"not run: {error}"
                    else:
                        prepare_started = time.monotonic()
                        try:
                            prepare_deadline = step_deadline("build", prepare_started)
                            prepare_nightly_data(
                                tree, target, build_log,
                                max(60.0, prepare_deadline - time.monotonic()))
                            build_data_prepared = True
                        except subprocess.TimeoutExpired:
                            build_ok = False
                            build_error = f"build {deadline_text('build')} reached; see build.log"
                        except (OSError, RuntimeError) as error:
                            build_ok, build_error = False, f"{error}"
                        if build_ok:
                            lanes = run_lanes(tree, run_dir, work, lane_base,
                                              step_deadline("lanes", step_start), branch, only_lanes)
                            step["status"] = "ran: " + counts_text(count(lanes))
                        else:
                            reason = f"build data preparation failed: {build_error}; see build.log"
                            lanes, step["status"] = lane_rows("NOT_RUN", reason), f"not run: {reason}"
        step["wall_s"] = round(time.monotonic() - step_start, 1)

    cell_steps = [name for name in STEPS if name in ("panel", "tui")]
    build_ran = bool(cell_steps and not cutoff_reached() and not unavailable
                     and not note_quiet_lock() and tree is not None and build_ok)
    if build_ran:
        disk_reason = guard_disk(branch, target)
        if disk_reason:
            unavailable, build_ran = disk_reason, False
    if build_ran:
        build_started = time.monotonic()
        try:
            binaries = build(tree, target, run_dir, build_log, data_prepared=build_data_prepared)
        except subprocess.TimeoutExpired:
            build_ok, build_error = False, f"build {deadline_text('build')} reached; see build.log"
        except (subprocess.CalledProcessError, OSError, RuntimeError) as error:
            build_ok, build_error = False, f"{error}"
        if build_ok:
            missing_binaries = [
                f"{frontend}-play" for frontend in cell_steps
                if binaries.get(f"{frontend}-play") is None
            ]
            if missing_binaries:
                build_ok = False
                build_error = ("build did not produce required binary: "
                               + ", ".join(missing_binaries))
        log(f"{branch}: build {'ok' if build_ok else 'FAILED'}")
    build_wall = round(time.monotonic() - build_started, 1)

    for frontend in cell_steps:
        step = steps[frontend]
        step_start = time.monotonic()
        reason_unavailable, reason_not_run = unavailable, None
        binary = binaries.get(f"{frontend}-play")
        if cutoff_reached():
            reason_not_run = "morning cutoff reached before this step"
        if note_quiet_lock():
            reason_unavailable = f"MAC-QUIET: {_quiet_lock_reason}"
        if (not build_ok or binary is None) and not reason_unavailable and not reason_not_run:
            # A failed or incomplete build cannot provide a frontend for its cells.
            # Mark the cells NOT_RUN and do not start the engine.
            build_detail = (build_error or "").strip().lstrip(";").strip()
            reason_not_run = (f"build failed: {build_detail}" if build_detail
                              else "the build did not run; see build.log")
        if not reason_unavailable and not reason_not_run and REQUIRE_CONSOLE:
            ok, detail, _ = console_session()
            if not ok:
                reason_unavailable = detail
        if not reason_unavailable and not reason_not_run:
            try:
                ok, detail = engine_start(run_dir)
            except QuietLockError as error:
                ok, detail = False, str(error)
            engine_status = detail
            if not ok:
                if note_quiet_lock():
                    reason_unavailable = f"MAC-QUIET: {_quiet_lock_reason}"
                elif ENGINE_MODE == "remote":
                    reason_unavailable = remote_engine_failure(detail)
                else:
                    reason_not_run = f"engine {detail}"
        rows, runnable = cell_rows(frontend, cells, run_dir, cell_base, skips, reason_unavailable, reason_not_run)
        if runnable and binary is not None:
            rows += run_cells(frontend, binary, runnable, run_dir, work, cell_base,
                              parallel if frontend == "tui" else PANEL_PARALLEL,
                              step_deadline(frontend, step_start), branch)
            step["status"] = "ran: " + counts_text(count(rows))
        elif reason_unavailable:
            step["status"] = f"unavailable: {reason_unavailable}"
        else:
            step["status"] = f"not run: {reason_not_run}"
        if ENGINE_MODE == "local":
            engine_stop(run_dir)
        order = {cell: index for index, cell in enumerate(cells)}
        rows.sort(key=lambda r: order.get(r.cell, len(order)))
        if frontend == "panel":
            panel = rows
        else:
            results = rows
        step["wall_s"] = round(time.monotonic() - step_start, 1)
    latency_rows: list[CellResult] = []
    latency_meta: dict | None = None
    if latency_active:
        step = steps["latency"] = {"status": "not started", "deadline_s": STEP_DEADLINE_S["latency"]}
        step_start = time.monotonic()
        if cutoff_reached():
            step["status"] = "not run: morning cutoff reached before this step"
        else:
            latency_rows, latency_meta = run_latency_pass(
                branch, binaries.get("tui-play"), latency_names, bands_wanted, run_dir, work,
                cell_base, skips, parallel, {row.cell: row for row in results}, unavailable, build_ok)
            step["status"] = "ran: " + latency_counts_text(count_latency_classes(latency_rows))
        step["wall_s"] = round(time.monotonic() - step_start, 1)
    rmtree(work)
    if not build_ok and engine_status == "not started":
        engine_status = "not started (build failed)"
    meta = dict(
        job=JOB, run=run_dir.name, branch=branch, commit=commit, commit_full=commit_full,
        revision=int(REVISION), cells_file=cells_file,
        branch_list=branch_list_info, self_update=self_update_info,
        **ident, started=started, finished=now_iso(),
        wall_s=round(time.monotonic() - started_wall, 1), parallel=parallel,
        cell_cap_s=CELL_CAP_S, cell_caps_s=CELL_CAPS_S, run_deadline_s=RUN_DEADLINE_S, profile=PROFILE,
        interrupted=_stop.is_set() or _quiet_lock_reason is not None, quiet_lock=_quiet_lock_reason,
        steps=steps, session=session, unavailable=unavailable,
        build=dict(ok=build_ok, ran=build_ran, wall_s=build_wall, error=build_error,
                   tui_play_sha256=sha256(binaries["tui-play"]) if binaries.get("tui-play", Path()).is_file() else None,
                   panel_play_sha256=sha256(binaries["panel-play"]) if binaries.get("panel-play", Path()).is_file() else None),
        engine=engine_summary(engine_status, local_identity),
        catalog_commit=catalog_commit, runner_commit=runner_commit,
        tree=str(tree) if tree else None,
    )
    meta["cutoff_reached"] = cutoff_reached()
    controller_run_id = os.environ.get("NIGHTLY_RUN_ID")
    if controller_run_id:
        meta["nightly_run_id"] = controller_run_id
    if catalog_before is not None and catalog_before == catalog_proof_identity(CATALOG):
        meta["catalog_identity"] = catalog_before
    # Informational only: a failed check reports UNAVAILABLE and never
    # changes a cell's outcome or the run's exit status.
    meta["rs2b0t_api"] = check_rs2b0t_api_drift(tree, CATALOG)
    if latency_meta is not None:
        meta["latency"] = latency_meta
    write_summary(run_dir, meta, lanes, panel, results, latency_rows)
    write_source_manifest(run_dir)
    wtext(run_dir / "DONE", meta["finished"] + "\n")
    sections = {"lanes": lanes, "panel": panel, "tui": results}
    if STEPS == ["tui"]:
        line = counts_text(count(results))
    else:
        line = "; ".join(f"{name} {counts_text(count(sections[name]))}" for name in STEPS if name in sections)
    if latency_rows:
        line += "; latency " + latency_counts_text(count_latency_classes(latency_rows))
    log(f"{branch}: summary {meta['run']}: {line}")
    return run_dir


def git_head(path: Path) -> str:
    try:
        return run(git_cmd("-C", str(path), "rev-parse", "--short=9", "HEAD")).stdout.strip() or "unknown"
    except (subprocess.CalledProcessError, OSError):
        return "unknown"


def current_runner_commit() -> str:
    override = os.environ.get(RUNNER_COMMIT_ENV)
    if override is None:
        return git_head(RUNNER_REPO)
    if re.fullmatch(r"[0-9a-f]{40}", override):
        return override[:9]
    if re.fullmatch(r"[0-9a-f]{9}", override):
        return override
    return "unknown"


def prune_local() -> None:
    cutoff = time.time() - KEEP_DAYS * 86400
    runs = runs_root()
    for entry in runs.iterdir() if runs.is_dir() else []:
        if (entry.is_dir() and not entry.name.startswith(".")
                and entry.name.endswith(RUN_SUFFIX) and entry.stat().st_mtime < cutoff):
            rmtree(entry)
            log(f"pruned local run {entry.name} (older than {KEEP_DAYS} days; the archive keeps it)")


# ---------------------------------------------------------------- nights


def night_of(moment: dt.datetime) -> dt.date:
    """The date of the most recent scheduled start at or before `moment`."""
    hour, minute = (int(part) for part in NIGHT_START.split(":"))
    start = moment.replace(hour=hour, minute=minute, second=0, microsecond=0)
    return (start if moment >= start else start - dt.timedelta(days=1)).date()


def started_marker(day: dt.date) -> Path:
    suffix = "-quest" if JOB == "quest" else ""
    return ROOT / "state" / f"started-{day:%Y-%m-%d}{suffix}"


def on_signal(signum, _frame) -> None:
    log(f"signal {signum}: stopping cells")
    _stop.set()
    with _children_lock:
        kills = list(_children.values())
    for kill in kills:
        kill()


def take_lock():
    lock = open(ROOT / ".nightly.lock", "w")
    try:
        if IS_WINDOWS:
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return None
    return lock


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--branch", action="append", help="branch to test (repeatable; default branches.conf)")
    parser.add_argument("--cells", help="comma-separated cell names (default: every catalog cell)")
    parser.add_argument("--cells-file", type=Path,
                        help="file with one cell name per line (default NIGHTLY_CELLS_FILE; "
                             "a relative path is read beside this script; --cells wins)")
    parser.add_argument("--lanes", help="comma-separated CI lane names (default: every lane)")
    parser.add_argument(
        "--parallel", type=int,
        default=int(os.environ.get("NIGHTLY_PARALLEL", str(len(ENGINE_SLOTS) if ENGINE_SLOTS else 4))),
    )
    parser.add_argument(
        "--engine-slots",
        help="comma-separated dedicated engine slots (game_port:http_port or host:game_port:http_port; "
             "default NIGHTLY_ENGINE_SLOTS)",
    )
    parser.add_argument("--latency-bands",
                        help="comma-separated RTT bands in ms for the latency lane, "
                             "for example 50,100,150 (default NIGHTLY_LATENCY_BANDS; "
                             "an empty value turns the lane off)")
    parser.add_argument("--list", action="store_true", help="print the cell list of a checked-out tree and exit")
    parser.add_argument("--tree", type=Path, help="tree for --list")
    parser.add_argument("--catch-up", action="store_true",
                        help="at logon: if the last scheduled night never started, write it as UNAVAILABLE")
    args = parser.parse_args()
    if args.engine_slots is not None:
        try:
            ENGINE_SLOTS[:] = parse_engine_slots(args.engine_slots, ENGINE_HOST)
        except ValueError as error:
            parser.error(f"--engine-slots: {error}")
    latency_bands: list[int] | None = None
    if args.latency_bands is not None:
        try:
            latency_bands = parse_latency_bands(args.latency_bands)
        except ValueError as error:
            parser.error(f"--latency-bands: {error}")
    if args.list:
        skips = read_skips(HERE / "skip.conf")
        listed = catalog_cells(args.tree or Path.cwd())
        for cell in listed:
            print(f"{cell}\tSKIP: {skips[cell]}" if cell in skips else cell)
        bands = LATENCY_BANDS if latency_bands is None else latency_bands
        if bands:
            latency_path = cells_file_path(None, LATENCY_CELLS_FILE) or (HERE / "cells-latency.conf")
            try:
                latency_names = read_list(latency_path)
            except OSError as error:
                print(f"# latency lane: cannot read {latency_path}: {error}")
                return 1
            unknown = [cell for cell in latency_names if cell not in listed]
            if unknown:
                print(f"# latency lane: names not in the catalog: {', '.join(unknown)}")
                return 1
            print(f"# latency lane: branch {LATENCY_BRANCH}, bands "
                  f"{','.join(str(band) for band in bands)} ms RTT, {len(latency_names)} cells, "
                  f"list {latency_path.name}")
            for cell in latency_names:
                for band in bands:
                    print(f"# latency\t{cell}\t{band_name(band)}")
        return 0
    # The self-update re-executes this same script path, so it runs before the
    # branch list is read: the new code decides the night's branches. --list
    # stays a read-only query of a checked-out tree and never updates.
    self_update_info = supplied_self_update_info(
        maybe_self_update(RUNNER_REPO, HERE / "run_nightly.py")
    )
    branches, branch_info = resolve_branch_list(args.branch, RUNNER_REPO)
    log(f"branch list: {branch_list_text(branch_info)}")
    log(f"self-update: {self_update_text(self_update_info)}")
    only = [c.strip() for c in args.cells.split(",") if c.strip()] if args.cells else None
    only_exact, cells_file = False, None
    if only is None:
        cells_path = cells_file_path(args.cells_file, os.environ.get("NIGHTLY_CELLS_FILE"))
        if cells_path is not None:
            only, only_exact, cells_file = read_list(cells_path), True, cells_path.name
            if not only:
                log(f"cells file {cells_path} names no cells; exiting")
                return 1
    only_lanes = [c.strip() for c in args.lanes.split(",") if c.strip()] if args.lanes else None
    if note_quiet_lock():
        log("nightly skipped before start because MAC-QUIET.lock is present")
        return 0
    runs_root().mkdir(parents=True, exist_ok=True)
    (ROOT / "state").mkdir(parents=True, exist_ok=True)
    lock = take_lock()
    if lock is None:
        log("another nightly run holds the lock; exiting")
        return 1
    for name in ("SIGTERM", "SIGINT", "SIGBREAK"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), on_signal)
    moment = now()
    if args.catch_up:
        night = night_of(moment)
        if started_marker(night).exists():
            log(f"catch-up: the night of {night} started; nothing to record")
            return 0
        reason = (f"BotTest console session not active at the scheduled {NIGHT_START} start on {night} "
                  f"(the interactive task cannot run without it; recorded at logon {moment.isoformat(timespec='seconds')})")
        wtext(started_marker(night), moment.isoformat(timespec="seconds") + " catch-up\n")
        for branch in branches:
            run_branch(branch, args.parallel, only, only_lanes, unavailable=reason, date=night,
                       summary_only=True, only_exact=only_exact, cells_file=cells_file,
                       latency_bands=latency_bands,
                       branch_list=branch_info, self_update=self_update_info)
        return 0
    wtext(started_marker(night_of(moment)), moment.isoformat(timespec="seconds") + "\n")
    global _run_deadline
    if RUN_DEADLINE_S:
        _run_deadline = time.monotonic() + RUN_DEADLINE_S
    log(f"nightly start: branches {branches}, steps {STEPS}, parallel {args.parallel}"
        + (f", latency bands {LATENCY_BANDS if latency_bands is None else latency_bands}"
           if (LATENCY_BANDS if latency_bands is None else latency_bands) else ""))
    for branch in branches:
        if _stop.is_set() or note_quiet_lock():
            break
        if cutoff_reached():
            log("morning cutoff reached; no new branch will start")
            break
        run_branch(branch, args.parallel, only, only_lanes, only_exact=only_exact, cells_file=cells_file,
                   latency_bands=latency_bands,
                   branch_list=branch_info, self_update=self_update_info)
    if FRESH_TREES:
        prune_trees(branches)
    prune_local()
    log("nightly done")
    return 0


if __name__ == "__main__":
    sys.exit(main())
