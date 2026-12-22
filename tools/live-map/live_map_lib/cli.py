"""Command-line argument parsing and dispatch for live_map.py."""
from __future__ import annotations

import argparse
from collections.abc import Callable
import json
import sys

from live_map_lib.cells import list_cells, verify_cells
from live_map_lib.gitdiff import diff_paths
from live_map_lib.constants import ROOT
from live_map_lib.mapfile import load_map
from live_map_lib.model import MapError
from live_map_lib.planning import make_plan
from live_map_lib.repocheck import check_map
from live_map_lib.report import (
    cell_list_to_dict,
    format_cell_list,
    format_plan,
    plan_to_dict,
)
from live_map_lib.upstream import load_upstream_manifest


def _verify_cells_or_error(name_filter: str | None = None) -> int:
    try:
        return verify_cells(load_map(), name_filter or None)
    except (MapError, OSError) as error:
        print(f"live-map: {error}", file=sys.stderr)
        return 2


def _check_map_or_error() -> int:
    try:
        findings = check_map(load_map(), ROOT)
    except (MapError, OSError) as error:
        print(f"live-map: {error}", file=sys.stderr)
        return 2
    for finding in findings:
        print(f"live-map: {finding}", file=sys.stderr)
    if findings:
        return 1
    print("map.toml: every glob matches a file and every cell --test target exists")
    return 0


def _list_cells_or_error(name_filter: str, as_json: bool, verbose: bool) -> int:
    try:
        cells = list_cells(load_map(), name_filter or None)
    except (MapError, OSError) as error:
        print(f"live-map: {error}", file=sys.stderr)
        return 2
    if as_json:
        print(json.dumps(cell_list_to_dict(cells, name_filter or None), indent=2))
    else:
        print(format_cell_list(cells, name_filter or None, verbose=verbose))
    return 0


def _plan_for_paths(paths: list[str]):
    try:
        config = load_map()
        manifest = load_upstream_manifest()
        normalized = [path.removeprefix("./") for path in paths]
        return make_plan(normalized, config, manifest)
    except (MapError, OSError) as error:
        print(f"live-map: {error}", file=sys.stderr)
        return None


def _plan_for_diff(diff_range: str):
    try:
        config = load_map()
        manifest = load_upstream_manifest()
        paths = diff_paths(diff_range)
        return make_plan(paths, config, manifest)
    except (MapError, OSError) as error:
        print(f"live-map: {error}", file=sys.stderr)
        return None


def build_parser(description: str | None = None) -> argparse.ArgumentParser:
    epilog = (
        "Subcommands:\n"
        "  live_map.py run [RUNNER_ARGS...]  Execute selected cells via run_cells.py\n"
        "                                    (supports --suite, --cells, --diff, --dry-run).\n\n"
        "Examples:\n"
        "  live_map.py --list e2e.\n"
        "  live_map.py --paths crates/script/src/clue/talk.rs --json\n"
        "  live_map.py --diff dev..HEAD\n"
        "  live_map.py --verify-cells e2e.\n"
        "  live_map.py --check-map\n"
        "  live_map.py run --suite e2e. --evidence /path/to/evidence --dry-run"
    )
    parser = argparse.ArgumentParser(
        description=description,
        epilog=epilog,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--diff", metavar="BASE..HEAD", help="Plan covering cells for a Git diff.")
    group.add_argument(
        "--paths",
        nargs="+",
        metavar="PATH",
        help="Plan covering cells for repo-relative file paths.",
    )
    group.add_argument(
        "--list",
        nargs="?",
        const="",
        default=None,
        metavar="FILTER",
        help="List cells in map.toml, optionally filtered by substring/prefix.",
    )
    group.add_argument(
        "--verify-cells",
        nargs="?",
        const="",
        default=None,
        metavar="FILTER",
        help="Verify cargo-test selectors (all cells, or those matching FILTER).",
    )
    group.add_argument(
        "--check-map",
        action="store_true",
        help="Fail on map.toml globs that match no file and on cell --test targets that do not exist.",
    )
    group.add_argument("--self-test", action="store_true", help="Run the live-map unit tests.")
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON for --diff, --paths, and --list.",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Show full cell commands alongside selectors in --list output.",
    )
    return parser


def _emit_plan(plan, as_json: bool) -> int:
    if plan is None:
        return 2
    if as_json:
        print(json.dumps(plan_to_dict(plan), indent=2))
    else:
        print(format_plan(plan))
    return 1 if plan.uncovered or plan.unclassified else 0


def dispatch(
    argv: list[str] | None,
    description: str | None,
    self_test_fn: Callable[[], int],
) -> int:
    args = build_parser(description).parse_args(argv)
    if args.verify_cells is not None:
        return _verify_cells_or_error(args.verify_cells)
    if args.self_test:
        return self_test_fn()
    if args.check_map:
        return _check_map_or_error()
    if args.list is not None:
        return _list_cells_or_error(args.list, as_json=args.json, verbose=args.verbose)
    plan = _plan_for_paths(args.paths) if args.paths is not None else _plan_for_diff(args.diff)
    return _emit_plan(plan, as_json=args.json)
