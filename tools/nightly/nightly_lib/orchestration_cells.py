"""Frontend cell-step gating, shared-engine startup, and result recording."""

from __future__ import annotations

import run_nightly


def run_cell_steps(st: dict) -> None:
    """Gate each step separately, then share the engine and workers until both drain."""
    start = run_nightly.time.monotonic()
    batches = {}
    for frontend in st["cell_steps"]:
        unavailable, not_run, binary = _frontend_reasons(st, frontend)
        rows, cells = run_nightly.cell_rows(frontend, st["cells"], st["run_dir"], st["cell_base"],
                                            st["skips"], unavailable, not_run)
        if cells:
            deadline = run_nightly.step_deadline(frontend, start)
            batches[frontend] = run_nightly.CellBatch(frontend, binary, cells, deadline, rows)
        else:
            _finish_step(st, frontend, rows, start, unavailable, not_run)
    if not batches:
        return
    shared = any(not run_nightly.uses_lockstep(cell) for batch in batches.values() for cell in batch.cells)
    try:
        if shared:
            _start_shared_engine(st, batches, start)
        else:
            st["engine_status"] = "per-cell lockstep"
        if batches:
            parallel = st["parallel"] if "tui" in batches else run_nightly.PANEL_PARALLEL
            run_nightly.run_cell_batches(batches, st["run_dir"], st["work"], st["cell_base"], parallel, st["branch"])
    finally:
        if shared and run_nightly.ENGINE_MODE == "local":
            run_nightly.engine_stop(st["run_dir"])
    for batch in batches.values():
        _finish_step(st, batch.frontend, batch.rows, start, finished=batch.finished)


def _frontend_reasons(st: dict, frontend: str) -> tuple:
    """The (reason_unavailable, reason_not_run, binary) for one frontend step, after all gates."""
    reason_unavailable, reason_not_run = st["unavailable"], None
    binary = st["binaries"].get(frontend)
    if run_nightly.cutoff_reached():
        reason_not_run = "morning cutoff reached before this step"
    if run_nightly.note_quiet_lock():
        reason_unavailable = f"MAC-QUIET: {run_nightly._quiet_lock_reason}"
    if (not st["build_ok"] or binary is None) and not reason_unavailable and not reason_not_run:
        build_detail = (st["build_error"] or "").strip().lstrip(";").strip()
        reason_not_run = (f"build failed: {build_detail}" if build_detail
                          else "the build did not run; see build.log")
    if not reason_unavailable and not reason_not_run and run_nightly.REQUIRE_CONSOLE:
        ok, detail, _ = run_nightly.console_session()
        if not ok:
            reason_unavailable = detail
    return reason_unavailable, reason_not_run, binary


def _start_shared_engine(st: dict, batches: dict, start: float) -> None:
    """An unavailable shared engine must not block independent lockstep cells."""
    try:
        ok, detail = run_nightly.engine_start(st["run_dir"])
    except (run_nightly.QuietLockError, OSError, run_nightly.subprocess.CalledProcessError) as error:
        ok, detail = False, str(error)
    st["engine_status"] = detail
    if ok:
        return
    unavailable, not_run = _engine_failure(st, detail)
    for frontend, batch in list(batches.items()):
        blocked = [cell for cell in batch.cells if not run_nightly.uses_lockstep(cell)]
        rows, _ = run_nightly.cell_rows(frontend, blocked, st["run_dir"], st["cell_base"], {}, unavailable, not_run)
        batch.rows.extend(rows)
        batch.cells = [cell for cell in batch.cells if run_nightly.uses_lockstep(cell)]
        if not batch.cells:
            _finish_step(st, frontend, batch.rows, start, unavailable, not_run)
            del batches[frontend]


def _finish_step(st: dict, frontend: str, rows: list, start: float, unavailable=None, not_run=None,
                 *, finished=None) -> None:
    step = st["steps"][frontend]
    if unavailable:
        step["status"] = f"unavailable: {unavailable}"
    elif not_run:
        step["status"] = f"not run: {not_run}"
    else:
        step["status"] = "ran: " + run_nightly.counts_text(run_nightly.count(rows))
    step["wall_s"] = round((finished if finished is not None else run_nightly.time.monotonic()) - start, 1)
    _record_frontend(st, frontend, rows)


def _engine_failure(st: dict, detail: str) -> tuple:
    """Map a failed engine start to (reason_unavailable, reason_not_run)."""
    if run_nightly.note_quiet_lock():
        return f"MAC-QUIET: {run_nightly._quiet_lock_reason}", None
    if run_nightly.ENGINE_MODE == "remote":
        return run_nightly.remote_engine_failure(detail), None
    return None, f"engine {detail}"


def _record_frontend(st: dict, frontend: str, rows: list) -> None:
    """Sort the rows into catalog order and assign them to the panel or tui accumulator."""
    order = {cell: index for index, cell in enumerate(st["cells"])}
    rows.sort(key=lambda r: order.get(r.cell, len(order)))
    if frontend == "panel":
        st["panel"] = rows
    else:
        st["results"] = rows
