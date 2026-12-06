"""Series aggregation, per-repeat validation, and series checking."""

from __future__ import annotations

import copy
import statistics
from typing import Any

from .constants import (
    BUDGETS,
    HEADED_BUDGETS,
    IDLE_BUDGETS,
    RESULT_SCHEMA,
    SERIES_SCHEMA,
    STARTUP_BUDGETS,
    WORKING_BUDGETS,
)
from .errors import InvalidEvidence, InvalidRefresh
from .fields import _fields, _integer, _mapping, _number, _release_tuple, _require_repeat_shape, _string
from .frames import _headed_frames
from .identity import _identity_projection, _validate_identity
from .limits import _validate_effective_limits
from .startup import _validate_startup
from .storage import _validate_storage
from .work_oracle import _score_idle_work, score_work_oracle


def aggregate_repeats(repeats: list[dict[str, Any]]) -> dict[str, Any]:
    """Build one series only from exactly three non-overlapping ordered runs."""
    if not isinstance(repeats, list) or len(repeats) != 3:
        raise InvalidEvidence("a series requires exactly three sequential repeats")
    rows = [_require_repeat_shape(repeat, f"repeats[{index}]") for index, repeat in enumerate(repeats)]
    if [row["repeat_index"] for row in rows] != [1, 2, 3]:
        raise InvalidEvidence("repeat_index values must be ordered exactly 1, 2, 3")
    first = rows[0]
    projection = _identity_projection(first)
    previous_end = 0
    for index, row in enumerate(rows):
        if row["release"] != first["release"]:
            raise InvalidEvidence("repeats have different release identities")
        if row["budget_id"] != first["budget_id"] or row["n"] != first["n"]:
            raise InvalidEvidence("repeats have different budget or population identities")
        if _identity_projection(row) != projection:
            raise InvalidEvidence("repeats have different reference, host, engine, or storage identities")
        start = row["started_monotonic_ns"]
        if index and start < previous_end:
            raise InvalidEvidence("repeat intervals overlap or are out of sequential order")
        previous_end = row["finished_monotonic_ns"]
    return {
        "schema": SERIES_SCHEMA,
        "release": first["release"],
        "budget_id": first["budget_id"],
        "n": first["n"],
        "repeats": copy.deepcopy(rows),
    }


def _repeat_cost(repeat: dict[str, Any], budget_id: str, n: int) -> float:
    cost = _mapping(repeat["cost"], "cost")
    if budget_id in {"B-MEM-IDLE", "B-MEM-WORK"}:
        _fields(cost, {"process_rss_median_bytes", "process_rss_peak_bytes", "memory_limit_kill_count", "idle_cpu_ms_per_bot_per_wall_second"}, "cost")
        median = _integer(cost["process_rss_median_bytes"], "cost.process_rss_median_bytes")
        _integer(cost["process_rss_peak_bytes"], "cost.process_rss_peak_bytes")
        if _integer(cost["memory_limit_kill_count"], "cost.memory_limit_kill_count") > 0:
            raise InvalidEvidence("product memory limit killed a process during the measurement")
        _number(cost["idle_cpu_ms_per_bot_per_wall_second"], "cost.idle_cpu_ms_per_bot_per_wall_second")
        return median / n
    if budget_id in {"B-CPU-WORK", "B-CPU-HEADED"}:
        _fields(cost, {"process_cpu_seconds_per_wall_second_per_bot", "idle_cpu_ms_per_bot_per_wall_second"}, "cost")
        seconds = _number(cost["process_cpu_seconds_per_wall_second_per_bot"], "cost.process_cpu_seconds_per_wall_second_per_bot")
        _number(cost["idle_cpu_ms_per_bot_per_wall_second"], "cost.idle_cpu_ms_per_bot_per_wall_second")
        return seconds * (n if budget_id == "B-CPU-HEADED" else 1000.0)
    if budget_id in STARTUP_BUDGETS:
        _fields(cost, {"qualification_elapsed_seconds"}, "cost")
        return _number(cost["qualification_elapsed_seconds"], "cost.qualification_elapsed_seconds")
    raise InvalidEvidence(f"unsupported budget id {budget_id}")


def _validate_repeat(
    repeat: dict[str, Any], budget_id: str, n: int
) -> tuple[float | None, dict[str, Any] | None, list[dict[str, Any]], list[str]]:
    if repeat["budget_id"] != budget_id:
        raise InvalidEvidence("repeat budget id does not match the series")
    if repeat["n"] != BUDGETS[budget_id]["population"] or repeat["n"] != n:
        raise InvalidEvidence(f"{budget_id} requires N={BUDGETS[budget_id]['population']}")
    _validate_identity(repeat, n)
    _validate_effective_limits(repeat, n)
    _validate_storage(repeat, cold=budget_id == "B-START-COLD")
    work_result: dict[str, Any] | None = None
    if budget_id in WORKING_BUDGETS:
        if "work" not in repeat:
            raise InvalidEvidence("working repeat has no W work-oracle evidence")
        work_result = score_work_oracle(repeat["work"], expected_population=n)
    elif budget_id in IDLE_BUDGETS:
        if "work" not in repeat:
            raise InvalidEvidence("idle repeat has no tick-order and emission evidence")
        work_result = _score_idle_work(repeat["work"], expected_population=n)
    elif budget_id in STARTUP_BUDGETS:
        _validate_startup(repeat, budget_id)
    frames, frame_cost, guards = _headed_frames(repeat, budget_id) if budget_id in HEADED_BUDGETS else ([], None, [])
    scalar = frame_cost if budget_id == "B-FRAME" else _repeat_cost(repeat, budget_id, n)
    return scalar, work_result, frames, guards


def _series_header(root: dict[str, Any], mode: str) -> str:
    if root["schema"] != SERIES_SCHEMA:
        raise InvalidEvidence(f"series.schema must be {SERIES_SCHEMA}")
    release = _string(root["release"], "series.release")
    _integer(root["n"], "series.n", minimum=1)
    release_version = _release_tuple(release)
    if mode not in {"report-only", "gate"}:
        raise InvalidEvidence("mode must be report-only or gate")
    if mode == "gate" and release_version < (0, 3, 1):
        raise InvalidEvidence("performance budgets are report-only before release 0.3.1")
    return release


def _match_aggregate(root: dict[str, Any], aggregated: dict[str, Any]) -> None:
    if root["budget_id"] != aggregated["budget_id"]:
        raise InvalidEvidence("series budget_id does not match its repeats")
    if root["release"] != aggregated["release"] or root["n"] != aggregated["n"]:
        raise InvalidEvidence("series release or population does not match its repeats")


class _SeriesTally:
    """Accumulated evidence rows across the three repeats of one series."""

    def __init__(self) -> None:
        self.scalars: list[float] = []
        self.repeat_rows: list[dict[str, Any]] = []
        self.invalid_reasons: list[str] = []
        self.work_results: list[dict[str, Any]] = []
        self.frame_results: list[dict[str, Any]] = []
        self.frame_guards: list[str] = []
        self.invalid_refresh = False


def _score_repeat_rows(repeat: dict[str, Any], budget_id: str, n: int, tally: _SeriesTally) -> None:
    scalar, work_result, frames, guards = _validate_repeat(repeat, budget_id, n)
    tally.frame_guards.extend(guards)
    if frames:
        tally.frame_results.append({"repeat_index": repeat["repeat_index"], "lanes": frames})
    if scalar is not None:
        tally.scalars.append(scalar)
    repeat_status = "VALID"
    if work_result is not None:
        tally.work_results.append({"repeat_index": repeat["repeat_index"], **work_result})
        if work_result["status"] != "PASS":
            repeat_status = "INVALID"
            tally.invalid_reasons.append(
                f"repeat {repeat['repeat_index']} work oracle is {work_result['status']}"
            )
    if any(frame["status"] != "PASS" for frame in frames):
        repeat_status = "INVALID"
        tally.invalid_reasons.append(f"repeat {repeat['repeat_index']} delivered-frame oracle did not pass")
    if guards and repeat_status == "VALID":
        repeat_status = "BUDGET_EXCEEDED"
    tally.repeat_rows.append({"repeat_index": repeat["repeat_index"], "status": repeat_status,
                              **({"cost": scalar} if scalar is not None else {})})


def _score_repeat(repeat: dict[str, Any], budget_id: str, n: int, tally: _SeriesTally) -> None:
    try:
        _score_repeat_rows(repeat, budget_id, n, tally)
    except InvalidEvidence as exc:
        tally.invalid_refresh |= isinstance(exc, InvalidRefresh)
        tally.invalid_reasons.append(f"repeat {repeat['repeat_index']}: {exc}")
        tally.repeat_rows.append({"repeat_index": repeat["repeat_index"],
                                  "status": "INVALID_REFRESH" if isinstance(exc, InvalidRefresh) else "INVALID",
                                  "reason": str(exc)})


def _kind_threshold(limit: dict[str, Any], aggregated: dict[str, Any]) -> tuple[Any, str]:
    kind = limit["kind"]
    if kind == "rss":
        return limit["limit_per_bot"], "bytes_per_bot"
    if kind == "cpu":
        return limit["limit_ms_per_bot"], "cpu_ms_per_bot_per_wall_second"
    if kind == "headed_cpu":
        reference = aggregated["repeats"][0]["identity"]["reference_id"]
        return (2 if reference == "REF-GPU-4C8G" else 1), "process_cores"
    if kind == "frame":
        return limit["limit_ms"], "presenting_callback_ms_p95"
    return limit["limit_seconds"], "seconds_to_stable_readiness"


def _series_status(
    tally: _SeriesTally, aggregated: dict[str, Any], limit: dict[str, Any]
) -> tuple[str, float | None, Any, str | None]:
    if tally.invalid_reasons or len(tally.scalars) != 3:
        return ("INVALID_REFRESH" if tally.invalid_refresh else "INVALID"), None, None, None
    median = statistics.median(tally.scalars)
    threshold, cost_unit = _kind_threshold(limit, aggregated)
    within = median <= threshold
    if limit["kind"] == "frame":
        within = within and not tally.frame_guards
    status = "WITHIN_BUDGET" if within else "BUDGET_EXCEEDED"
    return status, median, threshold, cost_unit


def _check_series_body(series: Any, mode: str) -> dict[str, Any]:
    root = _mapping(series, "series")
    _fields(root, {"schema", "release", "budget_id", "n", "repeats"}, "series")
    release = _series_header(root, mode)
    aggregated = aggregate_repeats(root["repeats"])
    _match_aggregate(root, aggregated)
    budget_id = aggregated["budget_id"]
    n = aggregated["n"]
    limit = BUDGETS[budget_id]
    tally = _SeriesTally()
    for repeat in aggregated["repeats"]:
        _score_repeat(repeat, budget_id, n, tally)
    status, median, threshold, cost_unit = _series_status(tally, aggregated, limit)
    result = {
        "schema": RESULT_SCHEMA,
        "release": release,
        "mode": mode,
        "configuration_id": aggregated["repeats"][0]["identity"]["reference_id"],
        "budget_id": budget_id,
        "population": n,
        "repeat_count": len(aggregated["repeats"]),
        "status": status,
        "overall": status,
        "limit": threshold if median is not None else None,
        "median_cost": median,
        "cost_unit": cost_unit if median is not None else None,
        "repeat_rows": tally.repeat_rows,
        "work_oracle": tally.work_results,
        "frame_oracle": tally.frame_results,
        "frame_guards": tally.frame_guards,
        "reasons": tally.invalid_reasons,
    }
    result["exit_code"] = 2 if status in {"INVALID", "INVALID_REFRESH"} else 1 if status == "BUDGET_EXCEEDED" and mode == "gate" else 0
    return result


def check_series(series: Any, *, mode: str = "report-only") -> dict[str, Any]:
    """Check a three-repeat series. Report-only never gates on budget excess."""
    try:
        return _check_series_body(series, mode)
    except InvalidEvidence as exc:
        return {
            "schema": RESULT_SCHEMA,
            "mode": mode,
            "status": "INVALID",
            "overall": "INVALID",
            "repeat_count": 0,
            "median_cost": None,
            "reasons": [str(exc)],
            "exit_code": 2,
        }