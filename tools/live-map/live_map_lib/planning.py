"""Planning: classify changed paths and select the covering live cells."""
from __future__ import annotations

from typing import Any

from live_map_lib.cells import _cell_fields
from live_map_lib.constants import UPSTREAM_RUNNER_CELL
from live_map_lib.globs import matches, matches_any
from live_map_lib.model import Cell, MapError, Plan, UpstreamCase, UpstreamManifest
from live_map_lib.upstream import select_upstream_cases


def _is_exact_test_source_cover(path: str, config: dict[str, Any]) -> bool:
    return any(
        pattern.endswith(".rs")
        and "/tests/" in f"/{pattern}"
        and not any(character in pattern for character in "*?[]")
        and matches(path, pattern)
        for row in config["cover"]
        for pattern in row["globs"]
    )


def _classify_path(
    path: str,
    config: dict[str, Any],
    live_globs: list[str],
    excluded_globs: list[str],
    live_exceptions: list[str],
) -> str:
    covered = any(matches_any(path, row["globs"]) for row in config["cover"])
    exact_test_source = _is_exact_test_source_cover(path, config)
    excluded = matches_any(path, excluded_globs) and not matches_any(
        path, live_exceptions
    )
    is_live = matches_any(path, live_globs)
    if exact_test_source:
        return "live"
    if excluded:
        return "not_live"
    if covered or is_live:
        return "live"
    return "unclassified"


def _classify_paths(
    unique_paths: list[str], config: dict[str, Any]
) -> tuple[list[str], list[str], list[str]]:
    live_globs = config["live"]["globs"]
    excluded_globs = config["not_live"]["globs"]
    live_exceptions = config["not_live"].get("exceptions", [])
    live_paths: list[str] = []
    not_live: list[str] = []
    unclassified: list[str] = []
    for path in unique_paths:
        kind = _classify_path(path, config, live_globs, excluded_globs, live_exceptions)
        if kind == "live":
            live_paths.append(path)
        elif kind == "not_live":
            not_live.append(path)
        else:
            unclassified.append(path)
    return live_paths, not_live, unclassified


def _select_cells_for_row(row: dict[str, Any], selected_cells: dict[str, Cell]) -> None:
    for cell_spec in row["cells"]:
        cell = _cell_fields(cell_spec, "cover row")
        previous = selected_cells.get(cell.command)
        if previous is None or cell.name < previous.name:
            selected_cells[cell.command] = cell


def _select_cells(
    live_paths: list[str], config: dict[str, Any]
) -> tuple[dict[str, Cell], list[str]]:
    selected_cells: dict[str, Cell] = {}
    uncovered: list[str] = []
    for path in live_paths:
        rows = [row for row in config["cover"] if matches_any(path, row["globs"])]
        if not rows:
            uncovered.append(path)
            continue
        for row in rows:
            _select_cells_for_row(row, selected_cells)
    return selected_cells, uncovered


def _upstream_runner_cell(config: dict[str, Any]) -> Cell | None:
    for index, row in enumerate(config["cover"]):
        for cell_spec in row["cells"]:
            candidate = _cell_fields(cell_spec, f"cover row {index + 1}")
            if candidate.name == UPSTREAM_RUNNER_CELL:
                return candidate
    return None


def make_plan(
    paths: list[str],
    config: dict[str, Any],
    upstream_manifest: UpstreamManifest | None = None,
) -> Plan:
    unique_paths = sorted(set(paths))
    live_paths, not_live, unclassified = _classify_paths(unique_paths, config)
    selected_cells, uncovered = _select_cells(live_paths, config)
    upstream_cases = (
        select_upstream_cases(unique_paths, upstream_manifest)
        if upstream_manifest is not None
        else ()
    )
    upstream_runner: Cell | None = None
    if upstream_cases:
        upstream_runner = _upstream_runner_cell(config)
        if upstream_runner is None:
            raise MapError(
                f"map.toml must define the {UPSTREAM_RUNNER_CELL!r} cell"
            )
        selected_cells[upstream_runner.command] = upstream_runner
    ordered_cells = tuple(sorted(selected_cells.values(), key=lambda cell: cell.name))
    return Plan(
        ordered_cells,
        tuple(uncovered),
        tuple(unclassified),
        tuple(not_live),
        upstream_cases=upstream_cases,
        upstream_runner=upstream_runner,
    )