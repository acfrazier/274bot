#!/usr/bin/env python3
"""Run the Mac nightly in a disposable Tart clone and publish its run folders."""
from __future__ import annotations

import argparse
import importlib
import os
import signal
import subprocess
import sys
from pathlib import Path
from typing import Any, Optional, Sequence

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

DEFAULT_SOURCE_REPO = "https://github.com/acfrazier/274bot"
DEFAULT_BASE = "274bot-mac-base"
GUEST_SHARE = "/Volumes/My Shared Files/sess"
VM_CPUS = 8
VM_MEMORY_MB = 16384
VM_DISK_GB = 160
MIN_FREE_GIB = 120
GIB = 1024 ** 3
NODE_VERSION = "26.12.1"
RUST_VERSION = "1.98.1"
PYTHON_VERSION = "3.13"


# ------------------------------------------------- branch list and self-update
#
# At the start of a night the controller takes its branch list from GitHub: it
# fetches the runner checkout's origin and reads tools/nightly/branches.conf
# from origin/dev. The precedence stays: --branch, then NIGHTLY_BRANCHES, then
# the GitHub list. A failed fetch falls back to the local file and records a
# note in the status file, so a night is never lost to a fetch failure.
#
# The controller also updates its own checkout (tools/nightly/ under the
# runner directory) to origin/dev before a night and re-executes itself, after
# the candidate passes a self-check (py_compile of the runner files plus its
# own unit tests, about a minute at most). The update is opt-in: only
# NIGHTLY_SELF_UPDATE=1 (set on the runner machines) updates. Anything else,
# including unset, keeps the old code. Only the runner checkout is ever
# touched: every git command below runs with -C at `repo`, the candidate is
# extracted under a temporary directory, and the re-exec runs the same script
# path again.
BRANCHES_REF = "origin/dev"
BRANCHES_REL = "tools/nightly/branches.conf"
SELF_UPDATE_ENV = "NIGHTLY_SELF_UPDATE"
SELF_UPDATE_DONE_ENV = "NIGHTLY_SELF_UPDATE_DONE"
SELF_UPDATE_FROM_ENV = "NIGHTLY_SELF_UPDATE_FROM"
# Set in the self-check subprocess: the updater's own tests skip when it is
# present, so a check never re-tests the updater recursively.
SELF_CHECK_ACTIVE_ENV = "NIGHTLY_SELF_CHECK_ACTIVE"
# The whole guard (py_compile plus the controller's own unit tests) fits in
# about a minute; a slower or hung check keeps the old code instead of the night.
SELF_UPDATE_TIMEOUT_S = 55
FETCH_TIMEOUT_S = 120
RUNNER_PY_FILES = ("run_nightly.py", "nightly-mac-guest.py", "latency_proxy.py")
# The packages those files import; the self-check compiles their modules too.
RUNNER_LIB_DIRS = ("nightly_lib", "mac_guest_lib", "latency_proxy_lib")
SELF_TEST_FILE = "test_nightly_mac_guest.py"

if __name__ == "__main__" and "nightly_mac_guest" not in sys.modules:
    sys.modules["nightly_mac_guest"] = sys.modules["__main__"]

# Each submodule is imported and re-exported in dependency order: every shared
# name the tests patch lives here, and submodules read it back through
# `nightly_mac_guest.` so monkeypatches stay effective.
for _module_name in ("errors", "shell_tools", "gitops", "fs_staging", "archives",
                     "settings", "vm", "guest_tools", "guest",
                     "orchestrator_hosts", "orchestrator_staging", "orchestrator"):
    _module = importlib.import_module(f"mac_guest_lib.{_module_name}")
    for _name in dir(_module):
        if _name.startswith("__") or _name in ("annotations", "nightly_mac_guest"):
            continue
        globals().setdefault(_name, getattr(_module, _name))


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--branch", action="append", help="branch to run (repeatable; default branches.conf)")
    return parser.parse_args(argv)


def handle_signal(signum: int, _frame: Any) -> None:
    raise SystemExit(128 + signum)


def host_main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    settings = Settings.from_environment(dict(os.environ))
    settings.validate()
    # The self-update re-executes this same script path, so it runs before the
    # branch list is read: the new code decides the night's branches.
    self_update_info = maybe_self_update(settings.runner, Path(__file__),
                                         list(argv) if argv is not None else None)
    branches, branch_info = resolve_branches(args.branch, settings.runner)
    log(f"branch list: {branch_info['source']} ({branch_info['note']})")
    log(f"self-update: {self_update_info['status']} ({self_update_info['detail']})")
    for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(signum, handle_signal)
    return NightlyOrchestrator(settings, branches,
                               branch_list_info=branch_info,
                               self_update_info=self_update_info).run()


def main(argv: Optional[Sequence[str]] = None) -> int:
    guest_result = guest_cli(list(argv if argv is not None else sys.argv[1:]))
    if guest_result is not None:
        return guest_result
    try:
        return host_main(argv)
    except NightlyError as error:
        print(f"nightly-mac: {error}", file=sys.stderr, flush=True)
        return 1
    except subprocess.TimeoutExpired as error:
        print(f"nightly-mac: command timed out: {error.cmd}", file=sys.stderr, flush=True)
        return 1


if __name__ == "__main__":
    sys.exit(main())