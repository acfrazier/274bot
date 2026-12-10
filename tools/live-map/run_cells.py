#!/usr/bin/env python3
"""Run live cells listed in map.toml.

The runner uses one worker by default. Pass ``--jobs N`` to run independent
cells concurrently. Each cell keeps its own evidence, cache, and account prefix.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import importlib
import subprocess
import sys
import unittest
from pathlib import Path

# Running this file as a script must not create a second module object:
# submodules `import run_cells` and read every patched name from it.
if __name__ == "__main__" and "run_cells" not in sys.modules:
    sys.modules["run_cells"] = sys.modules["__main__"]

try:
    import live_map
except ModuleNotFoundError:  # pragma: no cover - direct path use
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import live_map


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--repo",
        default=str(DEFAULT_REPO),
        help="Repository root that runs the cells (defaults to this checkout).",
    )
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--cells", help="Comma-separated cell ids from map.toml.")
    group.add_argument(
        "--suite",
        help="Comma-separated cell name prefixes from map.toml (for example e2e. or e2e.sherlock,e2e.gatherer).",
    )
    group.add_argument("--diff", metavar="BASE..HEAD", help="Git range listed by live_map.")
    parser.add_argument(
        "--prefix",
        default=None,
        type=_prefix_type,
        help="Bot live name prefix, 1-4 characters (auto-generated 3-char base36 when omitted).",
    )
    parser.add_argument("--evidence", required=True, help="Evidence directory that receives receipts.")
    parser.add_argument("--passes", type=_passes_type, default=DEFAULT_PASSES,
                        help=f"Passes per cell (default {DEFAULT_PASSES}).")
    parser.add_argument(
        "--jobs",
        type=_jobs_type,
        default=1,
        help="Maximum concurrent cell workers (default 1).",
    )
    parser.add_argument("--engine-game-port", type=lambda v: _port(v, "--engine-game-port"),
                        default=DEFAULT_ENGINE_GAME_PORT)
    parser.add_argument("--engine-http-port", type=lambda v: _port(v, "--engine-http-port"),
                        default=DEFAULT_ENGINE_HTTP_PORT)
    parser.add_argument("--quest-game-port", type=lambda v: _port(v, "--quest-game-port"),
                        default=DEFAULT_QUEST_GAME_PORT)
    parser.add_argument("--quest-http-port", type=lambda v: _port(v, "--quest-http-port"),
                        default=DEFAULT_QUEST_HTTP_PORT)
    parser.add_argument("--catalog-root", default=None,
                        help="Local rs2b0t checkout root. Required when a selected cell uses ${CATALOG_ROOT}.")
    parser.add_argument("--unpack-source", default=None,
                        help="Revision decoded unpack directory copied to panel-home/.274bot/unpack-289. Required when a selected cell uses ${PANEL_LIVE_HOME}.")
    parser.add_argument("--partner-prefix", default=None,
                        help="Second account's name prefix, 1-4 characters and different from --prefix. Required when a selected cell uses ${BOT_LIVE_PARTNER_NAME_PREFIX} (the BOT_LIVE_PARTNER_NAME_PREFIX variable is read when the flag is absent).")
    parser.add_argument("--dry-run", action="store_true",
                        help="Print each resolved command and engine environment as JSON without running cells.")
    parser.add_argument("--self-test", action="store_true", help="Run the runner unit tests.")
    return parser


def parse_run_args(argv: list[str] | None = None) -> argparse.Namespace:
    args = build_parser().parse_args(argv)
    if args.prefix is None:
        args.prefix = default_prefix()
    return args

def self_test() -> int:
    # Import the test modules dynamically: a static import here would close
    # an import cycle with the test modules, which import this facade.
    suite = unittest.TestSuite()
    loader = unittest.defaultTestLoader
    for module_name in (
        "selftest_verdict",
        "selftest_cli",
        "selftest_prereq",
        "selftest_env",
        "selftest_paths",
        "selftest_execution",
        "selftest_parallel",
    ):
        module = importlib.import_module(f"run_cells_lib.{module_name}")
        for name in dir(module):
            member = getattr(module, name)
            if isinstance(member, type) and issubclass(member, unittest.TestCase):
                suite.addTests(loader.loadTestsFromTestCase(member))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    return 0 if result.wasSuccessful() else 1


# Re-export the support modules so `run_cells.<name>` keeps resolving for
# external callers and for the test suite's patch targets.
_LIB_MODULES = (
    "cargo",
    "cellsel",
    "cli",
    "constants",
    "execution",
    "gate",
    "models",
    "paths_env",
    "prefixes",
    "prereqs",
    "repo",
    "upstream",
)
for _module_name in _LIB_MODULES:
    _module = importlib.import_module(f"run_cells_lib.{_module_name}")
    for _name in dir(_module):
        if not _name.startswith("__") and _name != "annotations":
            globals()[_name] = getattr(_module, _name)


def main(argv: list[str] | None = None) -> int:
    raw = list(argv) if argv is not None else sys.argv[1:]
    if raw == ["--self-test"] or (len(raw) == 1 and raw[0] == "--self-test"):
        return self_test()
    return run_main(argv)


if __name__ == "__main__":
    raise SystemExit(main())