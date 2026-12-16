#!/usr/bin/env python3
"""274bot nightly live run: build the frontends and run the selected cells.

The runner fetches each branch anonymously, builds with `--locked`, runs the
selected catalog cells, and writes `summary.json`, `summary.md`, per-cell
receipts and a source-side `SHA256SUMS`. `DONE` is written last.

Linux (malbec) runs two sequential jobs: the main job runs non-quest cells on
its private Engine A copy; the quest job runs only `quester_*` cells on its
separate local Engine Q copy. Both use `tui-harness`.

macOS (merlot) runs main cells through `lanes,panel,tui` against already-running
Engine A, then `quester_*` cells through `panel,tui` against Engine Q. Remote
engines are checked but never started, stopped, or changed. `MAC-QUIET.lock`
prevents startup, stops active live cells promptly, and marks those cells
UNAVAILABLE.

Windows runs the main job's CI lanes and cells through `panel-harness` and
`tui-harness` on ConPTY, then a separate quest job on Engine B. Engine B remains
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


# Running this file as a script must not create a second module object:
# submodules `import run_nightly` and read every patched name from it.
if __name__ == "__main__" and "run_nightly" not in sys.modules:
    sys.modules["run_nightly"] = sys.modules["__main__"]

# settings loads first and its names bind right away: the constants below
# are computed with its pure parsers, and a few default arguments in the
# function modules read its constants at their own import time.
import importlib

_settings = importlib.import_module("nightly_lib.settings")
for _name in dir(_settings):
    if _name.startswith("__") or _name in ("annotations", "run_nightly"):
        continue
    globals().setdefault(_name, getattr(_settings, _name))
del _name, _settings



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




TIMEZONE = load_timezone()
NAME_PREFIX = os.environ.get("NIGHTLY_NAME_PREFIX", JOB_DEFAULTS["name_prefix"])
PANEL_NAME_PREFIX = os.environ.get("NIGHTLY_PANEL_NAME_PREFIX", JOB_DEFAULTS["panel_name_prefix"])
KEEP_DAYS = int(os.environ.get("NIGHTLY_KEEP_DAYS", "14"))
KEEP_LOCAL_DATA_CACHE = int(os.environ.get("NIGHTLY_LOCAL_DATA_CACHE_KEEP", "4"))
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


# The operator's NIGHTLY_CELL_CAPS_S overrides stay separate from the
# defaults: a contract tree's caps sit under them, never over them.
try:
    OPERATOR_CELL_CAPS_S = parse_cell_caps(os.environ.get("NIGHTLY_CELL_CAPS_S", ""), {})
except ValueError as error:
    raise SystemExit(f"NIGHTLY_CELL_CAPS_S: {error}") from error
CELL_CAPS_S = {**CELL_CAPS_DEFAULT_S, **OPERATOR_CELL_CAPS_S}

# The tested tree's contract cell caps. Empty until a contract tree is
# loaded; effective_cell_caps then merges them under the operator overrides.
TREE_CELL_CAPS_S: dict = {}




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








_children: dict[int, Callable[[], None]] = {}
_children_lock = threading.Lock()


































# A Windows stat result has this bit in `st_file_attributes` for a junction,
# a directory symlink or any other reparse point.
_REPARSE_POINT = stat.FILE_ATTRIBUTE_REPARSE_POINT






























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



























# ---------------------------------------------------------------- disk guard

GB = 1024 ** 3
















# ---------------------------------------------------------------- sources







# ---------------------------------------------------------------- rs2b0t API drift



































































# ---------------------------------------------------------------- engine and session

















# ---------------------------------------------------------------- results


















# ---------------------------------------------------------------- cells









































# ---------------------------------------------------------------- latency lane































# ---------------------------------------------------------------- CI lanes
















# ---------------------------------------------------------------- summary


ORDER = ["FAIL", "TIMEOUT", "ERROR", "UNAVAILABLE", "NOT_RUN", "SKIP", "PASS"]














# ---------------------------------------------------------------- one branch









































# ---------------------------------------------------------------- nights














# Re-export the moved units so `run_nightly` keeps the original
# single-module surface, private helpers included: internal calls read
# them back through `run_nightly.` so tests can patch any of them.
# settings loaded first (above): a few default arguments read its
# constants at import time, so they must be bound before the function
# modules load.
for _module_name in ("settings", "proc", "fs", "disk", "gitops", "selfupdate",
                     "api_drift", "trees", "data", "engine", "records", "cellenv",
                     "cellrun", "latency", "summary", "unchanged", "tree_contract",
                     "orchestration"):
    _module = importlib.import_module(f"nightly_lib.{_module_name}")
    for _name in dir(_module):
        if (_name.startswith("__") or _name in ("annotations", "run_nightly")
                or (_module_name == "tree_contract" and _name.startswith("_"))):
            continue
        globals().setdefault(_name, getattr(_module, _name))
del _module_name, _module, _name

if __name__ == "__main__":
    sys.exit(main())
