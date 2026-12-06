"""The unchanged-run detection and its skip summary.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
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
    """True when the latency proxy, bands and per-cell rows are all complete and consistent."""
    latency = summary.get("latency")
    if not isinstance(latency, dict):
        return False
    if not _latency_proxy_ok(latency, proxy_sha256):
        return False
    if not _latency_bands_ok(latency, bands):
        return False
    return _latency_cells_ok(summary, cells, bands)


def _latency_proxy_ok(latency: dict, proxy_sha256: str) -> bool:
    """True when the latency proxy file, sha, branch, cells file and report-only flag all match."""
    proxy = latency.get("proxy")
    if (not isinstance(proxy, dict) or proxy.get("file") != run_nightly.LATENCY_PROXY.name
            or proxy.get("sha256") != proxy_sha256
            or latency.get("branch") != run_nightly.LATENCY_BRANCH
            or latency.get("cells_file") != run_nightly.LATENCY_CELLS_FILE
            or latency.get("report_only") is not True):
        return False
    return True


def _latency_bands_ok(latency: dict, bands: list[int]) -> bool:
    """True when the observed band rows match the expected band/rtt/one-way rows."""
    band_rows = latency.get("bands")
    if not isinstance(band_rows, list):
        return False
    expected_bands = [(run_nightly.band_name(band), band, band / 2) for band in bands]
    observed_bands = [(row.get("band"), row.get("rtt_ms"), row.get("one_way_ms"))
                      for row in band_rows if isinstance(row, dict)]
    return observed_bands == expected_bands


def _latency_cells_ok(summary: dict, cells: list[str], bands: list[int]) -> bool:
    """True when every (cell, band) latency row is present, terminal and not deadline-reached."""
    rows = summary.get("latency_cells")
    expected_rows = {(cell, band) for band in bands for cell in cells}
    if not isinstance(rows, list) or len(rows) != len(expected_rows):
        return False
    observed_rows = set()
    for row in rows:
        if not isinstance(row, dict) or row.get("result") not in run_nightly.TERMINAL_CELL_RESULTS:
            return False
        if "step deadline reached" in (
                str(row.get("reason") or "") + " " + str(row.get("first_failure") or "")).lower():
            return False
        observed_rows.add((row.get("cell"), row.get("latency_rtt_ms")))
    return observed_rows == expected_rows


def completed_run_matches(run_dir: Path, summary: dict, expected: dict, selected_cells: list[str],
                          cell_steps: list[str], *, step_deadlines: dict[str, int],
                          lane_names: list[str] | None, latency_cells: list[str],
                          latency_bands: list[int], latency_proxy_sha256: str | None) -> bool:
    """True when a finished run directory matches the current expectation in every compared field."""
    if (not (run_dir / "DONE").is_file() or summary.get("status") == "SKIPPED-UNCHANGED"
            or not selected_cells or not cell_steps
            or any(summary.get(key) != expected[key] for key in run_nightly.UNCHANGED_MATCH_FIELDS)
            or summary.get("catalog_identity") != expected.get("catalog_identity")
            or not _build_and_run_ok(summary)
            or not _steps_match(summary, step_deadlines)
            or not _cell_rows_match(summary, selected_cells, cell_steps)):
        return False
    if ((lane_names is not None and not _lane_rows_match(summary, lane_names))
            or (latency_bands and (latency_proxy_sha256 is None
                or not run_nightly._latency_rows_are_complete(summary, latency_cells, latency_bands, latency_proxy_sha256)))):
        return False
    return True


def _build_and_run_ok(summary: dict) -> bool:
    """True when the build ran successfully and the run was not interrupted or quiet-locked or over deadline."""
    build = summary.get("build")
    if not isinstance(build, dict) or build.get("ok") is not True or build.get("ran") is not True:
        return False
    if summary.get("interrupted") is not False or summary.get("quiet_lock"):
        return False
    run_deadline = summary.get("run_deadline_s")
    wall_s = summary.get("wall_s")
    return not (run_deadline and (not isinstance(wall_s, (int, float)) or wall_s >= run_deadline))


def _steps_match(summary: dict, step_deadlines: dict[str, int]) -> bool:
    """True when the summary steps match the expected deadlines and none hit a deadline."""
    steps = summary.get("steps")
    if not isinstance(steps, dict) or set(steps) != set(step_deadlines):
        return False
    for name, deadline_s in step_deadlines.items():
        step = steps.get(name)
        if (not isinstance(step, dict) or step.get("deadline_s") != deadline_s
                or "deadline reached" in str(step.get("status") or "").lower()):
            return False
    return True


def _cell_rows_match(summary: dict, selected_cells: list[str], cell_steps: list[str]) -> bool:
    """True when every frontend's cell rows are complete."""
    for frontend in cell_steps:
        rows = summary.get("panel_cells" if frontend == "panel" else "cells")
        if not run_nightly._rows_are_complete(rows, selected_cells, run_nightly.TERMINAL_CELL_RESULTS):
            return False
    return True


def _lane_rows_match(summary: dict, lane_names: list[str]) -> bool:
    """True when the lane rows match the expected names and every lane is terminal and not deadline-reached."""
    rows = summary.get("lanes")
    if not isinstance(rows, list) or [row.get("lane") for row in rows if isinstance(row, dict)] != lane_names:
        return False
    if any(not isinstance(row, dict) or row.get("result") not in run_nightly.TERMINAL_LANE_RESULTS
           or "deadline reached" in (
               str(row.get("reason") or "") + " " + str(row.get("first_failure") or "")).lower()
           for row in rows):
        return False
    return True


def _unchanged_roots() -> list[Path]:
    """The runs root plus any staged previous-runs root, in search order."""
    root = run_nightly.runs_root()
    roots = [root]
    previous_root = run_nightly.os.environ.get("NIGHTLY_PREVIOUS_RUNS_ROOT")
    if previous_root:
        staged_root = run_nightly.Path(previous_root)
        if staged_root != root:
            roots.append(staged_root)
    return roots


def _unchanged_candidates(roots: list[Path]) -> list | None:
    """The run directories under roots, newest first; None when the primary root is unreadable."""
    root = roots[0]
    try:
        candidates = _list_run_dirs(root)
    except OSError as error:
        run_nightly.log(f"unchanged-run search failed at {root}: {error}; running the branch")
        return None
    for candidate_root in roots[1:]:
        try:
            candidates.extend(_list_run_dirs(candidate_root))
        except OSError as error:
            run_nightly.log(f"staged prior-run search failed ({type(error).__name__}); running the branch")
    candidates.sort(key=lambda entry: entry.name, reverse=True)
    return candidates


def _list_run_dirs(candidate_root: Path) -> list:
    """The run directories directly under candidate_root."""
    return [entry for entry in candidate_root.iterdir()
            if entry.is_dir() and not entry.is_symlink()]


def _unchanged_proxy_sha256(latency_bands: list[int]) -> str | None | bool:
    """The latency proxy sha256, or False when hashing it failed; None when no latency bands."""
    if not latency_bands:
        return None
    try:
        return run_nightly.proxy_identity(run_nightly.LATENCY_PROXY)
    except OSError as error:
        run_nightly.log(f"unchanged-run latency check failed: {error}; running the branch")
        return False


def _unchanged_engine_identity(local_identity: dict | None) -> str | None | bool:
    """The engine source identity, or False when it or the local identity is unavailable."""
    source_identity = run_nightly.engine_source_identity(run_nightly.engine_source())
    if source_identity is None:
        run_nightly.log("unchanged-run engine identity unavailable; running the branch")
        return False
    if run_nightly.ENGINE_MODE == "local" and local_identity is None:
        run_nightly.log("unchanged-run local engine identity unavailable; running the branch")
        return False
    return source_identity


def _candidate_matches(previous: Path, summary: dict, context: dict) -> bool:
    """True when a candidate summary matches the expectation and the current engine identity."""
    if not isinstance(summary, dict) or not run_nightly.completed_run_matches(
            previous, summary, context["expected"], context["selected_cells"], context["cell_steps"],
            step_deadlines=context["step_deadlines"],
            lane_names=context["lane_names"], latency_cells=context["latency_cells"],
            latency_bands=context["latency_bands"], latency_proxy_sha256=context["proxy_sha256"]):
        return False
    engine = summary.get("engine")
    if (not isinstance(engine, dict) or engine.get("mode") != run_nightly.ENGINE_MODE
            or run_nightly.engine_source_identity(engine.get("source")) != context["source_identity"]):
        return False
    if run_nightly.ENGINE_MODE == "local" and engine.get("identity") != context["local_identity"]:
        return False
    return True


def _find_matching_candidate(candidates: list, context: dict) -> tuple[Path, str] | None:
    """The first candidate whose summary and engine match the context; None when none match."""
    engine_status = None
    for previous in candidates:
        try:
            summary = run_nightly.json.loads((previous / "summary.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if not _candidate_matches(previous, summary, context):
            continue
        engine = summary.get("engine")
        if engine_status is None:
            engine_status = _current_engine_status()
            if engine_status is False:
                return None
        if engine.get("status") == engine_status:
            return previous, engine_status
    return None


def _current_engine_status() -> str | bool:
    """The current engine status detail, or False when the engine check failed."""
    try:
        return run_nightly.engine_check()[1] if run_nightly.ENGINE_MODE == "remote" else run_nightly.LOCAL_ENGINE_STATUS
    except Exception as error:
        run_nightly.log(f"unchanged-run engine check failed: {error}; running the branch")
        return False


def _unchanged_identity_ready(expected: dict) -> bool:
    """True when the runner and self-update identities are both available; logs and returns False otherwise."""
    if run_nightly.env_flag(run_nightly.UNCHANGED_RUN_ENV, False):
        return False
    runner_commit = expected.get("runner_commit")
    if not isinstance(runner_commit, str) or runner_commit in ("", "unknown"):
        run_nightly.log("unchanged-run runner identity unavailable; running the branch")
        return False
    self_update = expected.get("self_update")
    if (not isinstance(self_update, dict) or self_update.get("status") == "unknown"
            or any(self_update.get(field) in (None, "", "unknown") for field in ("from", "to"))):
        run_nightly.log("unchanged-run self-update identity unavailable; running the branch")
        return False
    return True


def find_unchanged_run(expected: dict, selected_cells: list[str], cell_steps: list[str],
                       step_deadlines: dict[str, int], *, lane_names: list[str] | None,
                       latency_cells: list[str], latency_bands: list[int],
                       local_identity: dict | None) -> tuple[Path, str] | None:
    """The most recent prior run that matches the current expectation, else None."""
    if not _unchanged_identity_ready(expected):
        return None
    candidates = _unchanged_candidates(_unchanged_roots())
    if candidates is None:
        return None
    proxy_sha256 = _unchanged_proxy_sha256(latency_bands)
    if proxy_sha256 is False:
        return None
    source_identity = _unchanged_engine_identity(local_identity)
    if source_identity is False:
        return None
    context = {"expected": expected, "selected_cells": selected_cells, "cell_steps": cell_steps,
               "step_deadlines": step_deadlines, "lane_names": lane_names,
               "latency_cells": latency_cells, "latency_bands": latency_bands,
               "proxy_sha256": proxy_sha256, "source_identity": source_identity,
               "local_identity": local_identity}
    return _find_matching_candidate(candidates, context)
