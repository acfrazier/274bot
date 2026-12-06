"""Rendering the plan report printed by the live-map tool."""
from __future__ import annotations

from live_map_lib.constants import UPSTREAM_RUNNER_CELL
from live_map_lib.model import Plan


def format_plan(plan: Plan) -> str:
    native_cells = tuple(
        cell for cell in plan.cells if cell.name != UPSTREAM_RUNNER_CELL
    )
    lines = [f"Required native cells ({len(native_cells)}; run each 3 times):"]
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