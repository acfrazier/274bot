"""Rendering the plan report printed by the live-map tool."""
from __future__ import annotations

from typing import Any

from live_map_lib.constants import UPSTREAM_RUNNER_CELL
from live_map_lib.model import Cell, Plan

def format_plan(plan: Plan) -> str:
    native_cells = tuple(
        cell for cell in plan.cells if cell.name != UPSTREAM_RUNNER_CELL
    )
    lines = [f"Required native cells ({len(native_cells)}):"]
    if native_cells:
        lines.extend(
            line
            for cell in native_cells
            for line in (
                f"- {cell.name}",
                f"  Command: `{cell.command}`",
                f"  Test selector: `{cell.selector}`",
            )
        )
    else:
        lines.append("- None")
    lines.append(f"Adopted upstream cases ({len(plan.upstream_cases)}):")
    lines.extend(
        f"- {case.id} [{case.family}; {case.gate_class}]"
        for case in plan.upstream_cases
    )
    if not plan.upstream_cases:
        lines.append("- None")
    if plan.upstream_runner is not None:
        runner = plan.upstream_runner
        lines.extend(
            (
                f"Upstream runner (one grouped invocation): {runner.name}",
                f"  Command: `{runner.command}`",
                f"  Test selector: `{runner.selector}`",
            )
        )
    lines.append(f"Changed live paths without a covering cell ({len(plan.uncovered)}):")
    lines.extend(f"- {path}" for path in plan.uncovered)
    if not plan.uncovered:
        lines.append("- None")
    lines.append(f"Unclassified paths ({len(plan.unclassified)}):")
    lines.extend(f"- {path}" for path in plan.unclassified)
    if not plan.unclassified:
        lines.append("- None")
    lines.append(f"Not-live paths ignored: {len(plan.not_live)}")
    return "\n".join(lines)


def _cell_dict(cell: Cell) -> dict[str, str]:
    return {"name": cell.name, "command": cell.command, "selector": cell.selector}


def plan_to_dict(plan: Plan) -> dict[str, Any]:
    return {
        "cells": [_cell_dict(cell) for cell in plan.cells],
        "upstream_cases": [
            {
                "id": case.id,
                "path": case.path,
                "family": case.family,
                "gate_class": case.gate_class,
                "eligibility": case.eligibility,
                "deadline_seconds": case.deadline_seconds,
            }
            for case in plan.upstream_cases
        ],
        "upstream_runner": (
            _cell_dict(plan.upstream_runner)
            if plan.upstream_runner is not None
            else None
        ),
        "uncovered": list(plan.uncovered),
        "unclassified": list(plan.unclassified),
        "not_live": list(plan.not_live),
    }


def prefix_counts(cells: list[Cell]) -> dict[str, int]:
    counts: dict[str, int] = {}
    for cell in cells:
        prefix = cell.name.split(".", 1)[0]
        counts[prefix] = counts.get(prefix, 0) + 1
    return dict(sorted(counts.items()))


def _cell_list_lines(cells: list[Cell], verbose: bool) -> list[str]:
    if not cells:
        return ["- None"]
    width = max(len(cell.name) for cell in cells)
    lines: list[str] = []
    for cell in cells:
        lines.append(f"  {cell.name:<{width}}  {cell.selector}")
        if verbose:
            lines.append(f"    Command: {cell.command}")
    return lines


def format_cell_list(
    cells: list[Cell],
    name_filter: str | None = None,
    verbose: bool = False,
) -> str:
    header = (
        f"Cells matching {name_filter!r} ({len(cells)}):"
        if name_filter
        else f"Cells ({len(cells)}):"
    )
    summary = ", ".join(
        f"{prefix}={count}" for prefix, count in prefix_counts(cells).items()
    )
    return "\n".join([header, *_cell_list_lines(cells, verbose), f"By prefix: {summary or 'none'}"])

def cell_list_to_dict(
    cells: list[Cell],
    name_filter: str | None = None,
) -> dict[str, Any]:
    return {
        "filter": name_filter or None,
        "count": len(cells),
        "by_prefix": prefix_counts(cells),
        "cells": [_cell_dict(cell) for cell in cells],
    }