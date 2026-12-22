"""run_branch: one branch's full night, and the CLI main().

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective. The shared per-run state travels in one
dict (`st`) through the phase helpers below, each within the KISS
limits, so `run_branch` only sequences the phases.
"""

from __future__ import annotations

import run_nightly


def run_branch(branch: str, parallel: int, only: list[str] | None, only_lanes: list[str] | None,
               **kwargs) -> "run_nightly.Path":
    """One branch: sources, the steps in order, summary, DONE.

    `unavailable` writes a complete run where every lane and cell is
    UNAVAILABLE with that reason (nothing is built or started).
    `summary_only` is the logon catch-up for a missed night. It writes
    that same UNAVAILABLE run and does no other work. In particular it
    does not run the disk guard. See the guard call below.
    `only_exact` (a cells file) fails the run when a named cell is not in
    the catalog, instead of running the rest without a word: a committed
    cell list must not shrink silently when a cell is renamed or removed.
    `cells_file` only names that list in the summary.
    `latency_bands` overrides `NIGHTLY_LATENCY_BANDS` for this call; an
    explicit empty list turns the latency lane off. `latency_cells`
    overrides the cells file (`NIGHTLY_LATENCY_CELLS_FILE`).

    The remaining named arguments (`date`, `summary_only`, `only_exact`,
    `cells_file`, `latency_bands`, `latency_cells`, `branch_list`,
    `self_update`, `unavailable`) arrive in `**kwargs`; the signature
    keeps at most four positional parameters to satisfy the positional
    argument limit, and the tests call this with four positional
    arguments plus keywords.
    """
    st = {"branch": branch, "parallel": parallel, "only": only, "only_lanes": only_lanes,
          "unavailable": kwargs.get("unavailable"), "date": kwargs.get("date"),
          "summary_only": kwargs.get("summary_only", False),
          "only_exact": kwargs.get("only_exact", False), "cells_file": kwargs.get("cells_file"),
          "latency_bands": kwargs.get("latency_bands"), "latency_cells": kwargs.get("latency_cells"),
          "branch_list": kwargs.get("branch_list"), "self_update": kwargs.get("self_update")}
    _setup_state(st)
    _source_tree(st)
    try:
        run_nightly.load_tree_contract(st)
        _validate_cells(st)
        _expected_state(st)
        previous = _unchanged_previous(st)
    except RuntimeError as error:
        # A broken tree contract fails this branch, not the night: record
        # the failure, run no build, lanes or cells, and write the complete
        # summary so the next branch starts cleanly.
        return run_nightly.fail_broken_contract(st, error)
    if previous is not None:
        return _write_unchanged(st, previous)
    _init_run_state(st)
    _lanes_step(st)
    _build_step(st)
    _cell_steps(st)
    _latency_step(st)
    return _write_summary(st)


def _write_unchanged(st: dict, previous: tuple) -> "run_nightly.Path":
    """The unchanged-skip summary: reuse the previous complete run."""
    previous_dir, previous_engine_status = previous
    ctx = {"selected_cells": st["cells"], "step_deadlines": st["step_deadlines"], "previous": previous_dir,
           "engine_status": previous_engine_status, "local_identity": st["local_identity"],
           "started": st["started"], "started_wall": st["started_wall"], "tree": st["tree"], "session": st["session"]}
    return run_nightly.write_unchanged_summary(st["run_dir"], st["expected"], ctx)


def _setup_state(st: dict) -> None:
    """Identity, staging, the step table, the console session and the disk guard."""
    st["ident"] = run_nightly.platform_id()
    st["target"] = run_nightly.ROOT / "target" / run_nightly.slug(st["branch"])
    staging = run_nightly.runs_root() / f".building-{run_nightly.slug(st['branch'])}"
    run_nightly.rmtree(staging)
    staging.mkdir(parents=True)
    st["staging"] = staging
    st["started_wall"] = run_nightly.time.monotonic()
    st["started"] = run_nightly.now_iso()
    st["build_log"] = staging / "build.log"
    st["commit_full"] = st["commit"] = "unknown"
    st["tree"] = None
    st["build_ok"], st["build_error"], st["binaries"] = True, None, {}
    st["build_data_prepared"] = False
    st["build_started"] = run_nightly.time.monotonic()
    st["steps"] = {name: {"status": "not started", "deadline_s": run_nightly.STEP_DEADLINE_S[name]}
                   for name in run_nightly.STEPS}
    st["session"] = None
    st["input_unavailable"] = run_nightly.configured_input_unavailable()
    if st["unavailable"] is None:
        st["unavailable"] = st["input_unavailable"]
    if run_nightly.REQUIRE_CONSOLE and st["unavailable"] is None:
        ok, detail, facts = run_nightly.console_session()
        st["session"] = {"status": detail, **facts}
        if not ok:
            st["unavailable"] = detail
    # The disk guard runs before the sources too, so a full disk cannot fail
    # the clone that the UNAVAILABLE summary needs for its cell list. A
    # summary-only catch-up skips the guard. Catch-up runs in a 30-minute
    # task (windows/install-tasks.ps1). A large removal there could be
    # killed at that limit before the summary exists, and the missed night
    # would leave no record at all. Catch-up builds nothing, so it needs no
    # cleared disk. The next scheduled night runs the guard again, inside
    # its 11-hour task, and removes any over-cap target then.
    if st["summary_only"]:
        run_nightly.log(f"{st['branch']}: summary only; the disk guard does not run")
        st["disk_reason"] = None
    else:
        st["disk_reason"] = run_nightly.guard_disk(
            st["branch"], run_nightly.ROOT / "target" / f"{run_nightly.slug(st['branch'])}-ci"
            if "lanes" in run_nightly.STEPS else st["target"])
    if st["unavailable"] is None:
        st["unavailable"] = st["disk_reason"]


def _source_tree(st: dict) -> None:
    """Fetch or refresh the branch sources and move staging into the run directory."""
    try:
        if run_nightly.FRESH_TREES:
            st["tree"], st["commit_full"], st["commit"] = run_nightly.fresh_tree(st["branch"], st["build_log"])
        else:
            st["tree"] = run_nightly.tree_path(st["branch"])
            st["commit_full"], st["commit"] = run_nightly.update_tree(st["branch"], st["tree"], st["build_log"])
    except (run_nightly.subprocess.SubprocessError, OSError, RuntimeError, IndexError) as error:
        st["build_ok"], st["build_error"] = False, f"sources: {error}"
    st["run_dir"] = run_nightly.run_dir_for(st["branch"], st["commit"], st["date"])
    st["staging"].rename(st["run_dir"])
    st["build_log"] = st["run_dir"] / "build.log"
    run_nightly.log(f"{st['branch']}: {st['commit']} -> {st['run_dir'].name}")


def _validate_cells(st: dict) -> None:
    """Read the catalog cell list, honour --cells/--cells-file and validate the latency cell names."""
    st["skips"] = run_nightly.read_skips(run_nightly.HERE / "skip.conf")
    cells: list[str] = []
    try:
        if st["tree"] is not None:
            cells = run_nightly.extend_quest_cells(run_nightly.tree_cells(st["tree"]), st["tree"])
    except (OSError, ValueError, RuntimeError) as error:
        st["build_ok"] = False
        st["build_error"] = (st["build_error"] or "") + f"; cell list: {error}"
    st["cells"] = cells
    if st["only"] and st["only_exact"] and cells:
        unknown = [cell for cell in st["only"] if cell not in cells]
        if unknown:
            st["build_ok"] = False
            st["build_error"] = (st["build_error"] or "") + (
                f"; cell list: {st['cells_file'] or 'cells file'} names not in the catalog: "
                + ", ".join(unknown))
    _validate_latency(st)
    st["cells"] = run_nightly.select_job_cells(st["cells"], st["only"], run_nightly.JOB)


def _validate_latency(st: dict) -> None:
    """Decide whether the latency lane runs here and validate its cell names against the catalog."""
    st["bands_wanted"] = run_nightly.LATENCY_BANDS if st["latency_bands"] is None else st["latency_bands"]
    st["latency_enabled"] = (bool(st["bands_wanted"]) and st["branch"] == run_nightly.LATENCY_BRANCH
                             and run_nightly.JOB == "main" and "tui" in run_nightly.STEPS)
    if st["bands_wanted"] and not st["latency_enabled"]:
        run_nightly.log(f"{st['branch']}: latency lane does not run here (branch {st['branch']!r} vs {run_nightly.LATENCY_BRANCH!r}, "
            f"job {run_nightly.JOB}, steps {run_nightly.STEPS}); bands {st['bands_wanted']} ignored for this branch")
    st["latency_names"] = _latency_names(st)
    st["latency_active"] = st["latency_enabled"] and bool(st["latency_names"])
    if st["latency_enabled"] and not st["latency_names"]:
        run_nightly.log(f"{st['branch']}: latency lane names no cells for this run; it writes no band rows")


def _latency_names(st: dict) -> list[str]:
    """The latency lane's cell names: the --cells-file list, else the conf file, validated and narrowed."""
    if not st["latency_enabled"]:
        return []
    names = _latency_source_names(st)
    _validate_latency_names(st, names)
    st["latency_names"] = list(names)
    if st["only"]:
        # A hand run with --cells narrows the latency set the same way,
        # so the zero baseline and the band rows name the same cells.
        st["latency_names"] = [cell for cell in st["latency_names"] if cell in st["only"]]
    return st["latency_names"]


def _latency_source_names(st: dict) -> list[str]:
    """The raw latency cell names: the --cells-file override, else the configured cells file."""
    if st["latency_cells"] is not None:
        return list(st["latency_cells"])
    latency_path = run_nightly.cells_file_path(None, run_nightly.LATENCY_CELLS_FILE) or (run_nightly.HERE / "cells-latency.conf")
    try:
        return run_nightly.read_list(latency_path)
    except OSError as error:
        st["build_ok"] = False
        st["build_error"] = (st["build_error"] or "") + f"; latency cells file: {error}"
        return []


def _validate_latency_names(st: dict, names: list[str]) -> None:
    """Fail the run when a latency cell name is not in the catalog or is a quester cell."""
    cells = st["cells"]
    if not (cells and names):
        return
    unknown = [cell for cell in names if cell not in cells]
    if unknown:
        st["build_ok"] = False
        st["build_error"] = (st["build_error"] or "") + (
            f"; latency cell list: names not in the catalog: " + ", ".join(unknown))
    quest_names = [cell for cell in names if cell.startswith("quester_")]
    if quest_names:
        st["build_ok"] = False
        st["build_error"] = (st["build_error"] or "") + (
            f"; latency cell list: quest cells stay out of the latency lane: " + ", ".join(quest_names))


def _expected_state(st: dict) -> None:
    """Step deadlines, branch-list and self-update info, catalog and runner commits, expected and local identity."""
    st["cell_steps"] = [name for name in run_nightly.STEPS if name in ("panel", "tui")]
    st["step_deadlines"] = {name: run_nightly.STEP_DEADLINE_S[name] for name in run_nightly.STEPS}
    if st["latency_active"]:
        st["step_deadlines"]["latency"] = run_nightly.STEP_DEADLINE_S["latency"]
    st["branch_list_info"] = st["branch_list"] or {"source": "unknown", "commit": "", "note": ""}
    st["self_update_info"] = st["self_update"] or {"status": "unknown", "from": "", "to": "", "detail": ""}
    st["catalog_commit"] = run_nightly.git_head(run_nightly.CATALOG)
    st["runner_commit"] = run_nightly.current_runner_commit()
    st["expected"] = dict(
        job=run_nightly.JOB, branch=st["branch"], commit=st["commit"], commit_full=st["commit_full"],
        revision=int(run_nightly.REVISION), cells_file=st["cells_file"],
        branch_list=st["branch_list_info"], self_update=st["self_update_info"],
        **st["ident"],
        catalog_commit=st["catalog_commit"], runner_commit=st["runner_commit"],
        profile=run_nightly.PROFILE, parallel=st["parallel"], cell_cap_s=run_nightly.CELL_CAP_S,
        cell_caps_s=run_nightly.effective_cell_caps(), run_deadline_s=run_nightly.RUN_DEADLINE_S,
    )
    st["catalog_before"] = (run_nightly.catalog_proof_identity(run_nightly.CATALOG)
                            if st["build_ok"] and not st["input_unavailable"] and st["cells"] and st["cell_steps"] else None)
    if st["catalog_before"] is not None:
        st["expected"]["catalog_identity"] = st["catalog_before"]
    st["local_identity"] = run_nightly.local_engine_identity() if run_nightly.ENGINE_MODE == "local" else None
    st["lane_names"] = None
    if "lanes" in run_nightly.STEPS:
        st["lane_names"] = [name for name, _, _ in run_nightly.lane_list(st["tree"], require_generated=False)
                            if not st["only_lanes"] or name in st["only_lanes"]]


def _unchanged_previous(st: dict) -> tuple | None:
    """The previous run this night can skip, or None when any input is unavailable or the tree is missing."""
    if not (not st["input_unavailable"] and st["build_ok"] and st["tree"] is not None and st["cells"] and st["cell_steps"]):
        return None
    # A separate patched checkout is not covered by the shared engine identity.
    if run_nightly.LOCKSTEP:
        return None
    return run_nightly.find_unchanged_run(
        st["expected"], st["cells"], st["cell_steps"], st["step_deadlines"],
        lane_names=st["lane_names"],
        latency_cells=st["latency_names"] if st["latency_active"] else [],
        latency_bands=st["bands_wanted"] if st["latency_active"] else [],
        local_identity=st["local_identity"],
    )


def _init_run_state(st: dict) -> None:
    """Base dirs, the staging work dir, and the per-step result accumulators."""
    st["cell_base"] = run_nightly.CellResult(cell="", result="NOT_RUN", branch=st["branch"],
                                             commit=st["commit"], platform=st["ident"]["platform"])
    st["lane_base"] = run_nightly.LaneResult(lane="", result="NOT_RUN", branch=st["branch"],
                                             commit=st["commit"], platform=st["ident"]["platform"])
    st["work"] = run_nightly.ROOT / "work" / st["run_dir"].name
    st["lanes"] = []
    st["panel"] = []
    st["results"] = []
    st["engine_status"] = "not started"


def _lane_rows(st: dict, result: str, reason: str) -> list:
    """One row per configured lane, all carrying the same result and reason."""
    rows = []
    for name, args, _ in run_nightly.lane_list(st["tree"], require_generated=False):
        if st["only_lanes"] and name not in st["only_lanes"]:
            continue
        lane_dir = st["run_dir"] / "lanes" / name
        lane_dir.mkdir(parents=True, exist_ok=True)
        rows.append(run_nightly.write_lane(lane_dir, run_nightly.LaneResult(**{
            **run_nightly.asdict(st["lane_base"]), "lane": name, "result": result,
            "command": "cargo " + " ".join(args), "reason": reason})))
    return rows


def _lanes_step(st: dict) -> None:
    """The lanes step: the skip gates, then the CI-lane run when every gate passes."""
    if "lanes" not in run_nightly.STEPS:
        return
    step = st["steps"]["lanes"]
    step_start = run_nightly.time.monotonic()
    st["lanes_step_start"] = step_start
    result, lane_reason, status = _lanes_gate(st)
    if result is not None:
        st["lanes"], step["status"] = _lane_rows(st, result, lane_reason), status
    else:
        _lanes_run(st, step, step_start)
    step["wall_s"] = round(run_nightly.time.monotonic() - step_start, 1)


def _lanes_gate(st: dict) -> tuple[str | None, str, str]:
    """The lanes step's skip gates. ``(None, "", "")`` when the lanes run; else result, lane reason and status."""
    if run_nightly.cutoff_reached():
        reason = "morning cutoff reached before this lane step"
        return "NOT_RUN", reason, f"not run: {reason}"
    if run_nightly.note_quiet_lock():
        return "NOT_RUN", run_nightly._quiet_lock_reason, f"not run: {run_nightly._quiet_lock_reason}"
    if st["unavailable"]:
        return "UNAVAILABLE", st["unavailable"], f"unavailable: {st['unavailable']}"
    if st["tree"] is None or not st["build_ok"]:
        return "NOT_RUN", "sources failed; see build.log", "not run: sources failed"
    return None, "", ""


def _lanes_run(st: dict, step: dict, step_start: float) -> None:
    """Disk guard, console session, then the engine copy and data prep; each gate sets lanes and status."""
    disk_reason = run_nightly.guard_disk(st["branch"], run_nightly.ROOT / "target" / f"{run_nightly.slug(st['branch'])}-ci")
    if disk_reason:
        st["unavailable"] = disk_reason
        st["lanes"], step["status"] = _lane_rows(st, "UNAVAILABLE", disk_reason), f"unavailable: {disk_reason}"
        return
    ok, detail, _ = run_nightly.console_session()
    if not ok:
        st["lanes"], step["status"] = _lane_rows(st, "UNAVAILABLE", detail), f"unavailable: {detail}"
        return
    if run_nightly.note_quiet_lock():
        quiet = run_nightly._quiet_lock_reason
        st["lanes"], step["status"] = _lane_rows(st, "NOT_RUN", quiet), f"not run: {quiet}"
        return
    _lanes_engine_and_data(st, step, step_start)


def _lanes_engine_and_data(st: dict, step: dict, step_start: float) -> None:
    """Copy the engine, prepare nightly data, then run the lanes; record their results and status."""
    try:
        run_nightly.copy_engine(st["run_dir"])
    except run_nightly.QuietLockError as error:
        st["lanes"], step["status"] = _lane_rows(st, "NOT_RUN", str(error)), f"not run: {error}"
        return
    prepare_started = run_nightly.time.monotonic()
    try:
        prepare_deadline = run_nightly.step_deadline("build", prepare_started)
        run_nightly.prepare_nightly_data(st["tree"], st["target"], st["build_log"],
                                         max(60.0, prepare_deadline - run_nightly.time.monotonic()))
        st["build_data_prepared"] = True
    except run_nightly.subprocess.TimeoutExpired:
        st["build_ok"] = False
        st["build_error"] = f"build {run_nightly.deadline_text('build')} reached; see build.log"
    except (OSError, RuntimeError) as error:
        st["build_ok"], st["build_error"] = False, f"{error}"
    if st["build_ok"]:
        st["lanes"] = run_nightly.run_lanes(st["tree"], st["run_dir"], st["work"], st["lane_base"],
                                            run_nightly.step_deadline("lanes", step_start),
                                            st["branch"], st["only_lanes"])
        step["status"] = "ran: " + run_nightly.counts_text(run_nightly.count(st["lanes"]))
    else:
        reason = f"build data preparation failed: {st['build_error']}; see build.log"
        st["lanes"], step["status"] = _lane_rows(st, "NOT_RUN", reason), f"not run: {reason}"


def _build_step(st: dict) -> None:
    """The build step: guard, build, missing binaries, wall time."""
    build_ran = bool(st["cell_steps"] and not run_nightly.cutoff_reached() and not st["unavailable"]
                     and not run_nightly.note_quiet_lock() and st["tree"] is not None and st["build_ok"])
    if build_ran:
        disk_reason = run_nightly.guard_disk(st["branch"], st["target"])
        if disk_reason:
            st["unavailable"], build_ran = disk_reason, False
    if build_ran:
        st["build_started"] = run_nightly.time.monotonic()
        _run_build(st)
    st["build_ran"] = build_ran
    st["build_wall"] = round(run_nightly.time.monotonic() - st["build_started"], 1)


def _run_build(st: dict) -> None:
    """Run the cargo build and check the required binaries exist."""
    try:
        st["binaries"] = run_nightly.build(st["tree"], st["target"], st["run_dir"], st["build_log"],
                                           data_prepared=st["build_data_prepared"])
    except run_nightly.subprocess.TimeoutExpired:
        st["build_ok"], st["build_error"] = False, f"build {run_nightly.deadline_text('build')} reached; see build.log"
    except (run_nightly.subprocess.CalledProcessError, OSError, RuntimeError) as error:
        st["build_ok"], st["build_error"] = False, f"{error}"
    if st["build_ok"]:
        missing = [frontend for frontend in st["cell_steps"] if st["binaries"].get(frontend) is None]
        if missing:
            st["build_ok"] = False
            st["build_error"] = "build did not produce required binary: " + ", ".join(
                binary for binary, _features in run_nightly.frontend_builds(st["tree"], missing).values())
    run_nightly.log(f"{st['branch']}: build {'ok' if st['build_ok'] else 'FAILED'}")


def _cell_steps(st: dict) -> None:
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
        # A failed or incomplete build cannot provide a frontend for its cells.
        # Mark the cells NOT_RUN and do not start the engine.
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


def _latency_step(st: dict) -> None:
    """The latency step: register the step, run the band cells, record rows and meta."""
    st["latency_rows"] = []
    st["latency_meta"] = None
    if not st["latency_active"]:
        return
    step = st["steps"]["latency"] = {"status": "not started", "deadline_s": run_nightly.STEP_DEADLINE_S["latency"]}
    step_start = run_nightly.time.monotonic()
    if run_nightly.cutoff_reached():
        step["status"] = "not run: morning cutoff reached before this step"
    else:
        st["latency_rows"], st["latency_meta"] = run_nightly.run_latency_pass(
            st["branch"], st["binaries"].get("tui"), st["latency_names"], st["bands_wanted"],
            st["run_dir"], st["work"], st["cell_base"], st["skips"], st["parallel"],
            {row.cell: row for row in st["results"]}, st["unavailable"], st["build_ok"])
        step["status"] = "ran: " + run_nightly.latency_counts_text(
            run_nightly.count_latency_classes(st["latency_rows"]))
    step["wall_s"] = round(run_nightly.time.monotonic() - step_start, 1)


def _write_summary(st: dict) -> "run_nightly.Path":
    """Remove the staging dir, build the meta dict, write the summary, manifest, DONE and the log line."""
    run_nightly.rmtree(st["work"])
    if not st["build_ok"] and st["engine_status"] == "not started":
        st["engine_status"] = "not started (build failed)"
    meta = _build_meta(st)
    meta["cutoff_reached"] = run_nightly.cutoff_reached()
    if run_nightly.LOCKSTEP:
        meta["lockstep"] = True
    controller_run_id = run_nightly.os.environ.get("NIGHTLY_RUN_ID")
    if controller_run_id:
        meta["nightly_run_id"] = controller_run_id
    if st["catalog_before"] is not None and st["catalog_before"] == run_nightly.catalog_proof_identity(run_nightly.CATALOG):
        meta["catalog_identity"] = st["catalog_before"]
    # Informational only: a failed check reports UNAVAILABLE and never
    # changes a cell's outcome or the run's exit status.
    meta["rs2b0t_api"] = run_nightly.check_rs2b0t_api_drift(st["tree"], run_nightly.CATALOG)
    if st["latency_meta"] is not None:
        meta["latency"] = st["latency_meta"]
    run_nightly.write_summary(st["run_dir"], meta, st["lanes"], st["panel"], st["results"], st["latency_rows"])
    run_nightly.write_source_manifest(st["run_dir"])
    run_nightly.wtext(st["run_dir"] / "DONE", meta["finished"] + "\n")
    _log_summary(st, meta)
    return st["run_dir"]


def _build_meta(st: dict) -> dict:
    """The summary meta dict (everything except the post-hoc keys _write_summary adds)."""
    return dict(
        job=run_nightly.JOB, run=st["run_dir"].name, branch=st["branch"], commit=st["commit"], commit_full=st["commit_full"],
        revision=int(run_nightly.REVISION), cells_file=st["cells_file"],
        branch_list=st["branch_list_info"], self_update=st["self_update_info"],
        **st["ident"], started=st["started"], finished=run_nightly.now_iso(),
        wall_s=round(run_nightly.time.monotonic() - st["started_wall"], 1), parallel=st["parallel"],
        cell_cap_s=run_nightly.CELL_CAP_S, cell_caps_s=run_nightly.effective_cell_caps(), run_deadline_s=run_nightly.RUN_DEADLINE_S, profile=run_nightly.PROFILE,
        interrupted=run_nightly._stop.is_set() or run_nightly._quiet_lock_reason is not None, quiet_lock=run_nightly._quiet_lock_reason,
        steps=st["steps"], session=st["session"], unavailable=st["unavailable"],
        build=dict(ok=st["build_ok"], ran=st["build_ran"], wall_s=st["build_wall"], error=st["build_error"],
                   tui_play_sha256=run_nightly.sha256(st["binaries"]["tui"]) if st["binaries"].get("tui", run_nightly.Path()).is_file() else None,
                   panel_play_sha256=run_nightly.sha256(st["binaries"]["panel"]) if st["binaries"].get("panel", run_nightly.Path()).is_file() else None),
        engine=run_nightly.engine_summary(st["engine_status"], st["local_identity"]),
        catalog_commit=st["catalog_commit"], runner_commit=st["runner_commit"],
        tree=str(st["tree"]) if st["tree"] else None, tree_contract=st["tree_contract"],
    )


def _log_summary(st: dict, meta: dict) -> None:
    """The one-line summary log entry for this branch's run."""
    sections = {"lanes": st["lanes"], "panel": st["panel"], "tui": st["results"]}
    if run_nightly.STEPS == ["tui"]:
        line = run_nightly.counts_text(run_nightly.count(st["results"]))
    else:
        line = "; ".join(f"{name} {run_nightly.counts_text(run_nightly.count(sections[name]))}" for name in run_nightly.STEPS if name in sections)
    if st["latency_rows"]:
        line += "; latency " + run_nightly.latency_counts_text(run_nightly.count_latency_classes(st["latency_rows"]))
    run_nightly.log(f"{st['branch']}: summary {meta['run']}: {line}")


def _build_parser():
    """The nightly CLI argument parser."""
    parser = run_nightly.argparse.ArgumentParser(description=run_nightly.__doc__.splitlines()[0])
    parser.add_argument("--branch", action="append", help="branch to test (repeatable; default branches.conf)")
    parser.add_argument("--cells", help="comma-separated cell names (default: every catalog cell)")
    parser.add_argument("--cells-file", type=run_nightly.Path,
                        help="file with one cell name per line (default NIGHTLY_CELLS_FILE; "
                             "a relative path is read beside this script; --cells wins)")
    parser.add_argument("--lanes", help="comma-separated CI lane names (default: every lane)")
    parser.add_argument(
        "--parallel", type=int,
        default=int(run_nightly.os.environ.get("NIGHTLY_PARALLEL", "8" if run_nightly.IS_WINDOWS else "6")),
    )
    parser.add_argument(
        "--engine-slots",
        help="comma-separated dedicated engine slots (game_port:http_port or host:game_port:http_port; "
             "default NIGHTLY_ENGINE_SLOTS)",
    )
    parser.add_argument("--latency-bands",
                        help="comma-separated RTT bands in ms for the latency lane, "
                             "for example 50,100,150 (default NIGHTLY_LATENCY_BANDS; "
                             "an empty value turns the lane off)")
    parser.add_argument("--list", action="store_true", help="print the cell list of a checked-out tree and exit")
    parser.add_argument("--tree", type=run_nightly.Path, help="tree for --list")
    parser.add_argument("--catch-up", action="store_true",
                        help="at logon: if the last scheduled night never started, write it as UNAVAILABLE")
    return parser


def _apply_engine_slots(parser, args) -> None:
    """Parse --engine-slots into ENGINE_SLOTS, or error out."""
    if args.engine_slots is not None:
        try:
            run_nightly.ENGINE_SLOTS[:] = run_nightly.parse_engine_slots(args.engine_slots, run_nightly.ENGINE_HOST)
        except ValueError as error:
            parser.error(f"--engine-slots: {error}")


def _parse_latency_bands(parser, args) -> "list[int] | None":
    """Parse --latency-bands, or error out."""
    if args.latency_bands is None:
        return None
    try:
        return run_nightly.parse_latency_bands(args.latency_bands)
    except ValueError as error:
        parser.error(f"--latency-bands: {error}")


def _list_cells(args, latency_bands) -> int:
    """The --list query: print the catalog cell list (and the latency lane's) and exit."""
    skips = run_nightly.read_skips(run_nightly.HERE / "skip.conf")
    tree = args.tree or run_nightly.Path.cwd()
    listed = run_nightly.extend_quest_cells(run_nightly.catalog_cells(tree), tree)
    for cell in listed:
        print(f"{cell}\tSKIP: {skips[cell]}" if cell in skips else cell)
    bands = run_nightly.LATENCY_BANDS if latency_bands is None else latency_bands
    if bands:
        latency_path = run_nightly.cells_file_path(None, run_nightly.LATENCY_CELLS_FILE) or (run_nightly.HERE / "cells-latency.conf")
        try:
            latency_names = run_nightly.read_list(latency_path)
        except OSError as error:
            print(f"# latency lane: cannot read {latency_path}: {error}")
            return 1
        unknown = [cell for cell in latency_names if cell not in listed]
        if unknown:
            print(f"# latency lane: names not in the catalog: {', '.join(unknown)}")
            return 1
        print(f"# latency lane: branch {run_nightly.LATENCY_BRANCH}, bands "
              f"{','.join(str(band) for band in bands)} ms RTT, {len(latency_names)} cells, "
              f"list {latency_path.name}")
        for cell in latency_names:
            for band in bands:
                print(f"# latency\t{cell}\t{run_nightly.band_name(band)}")
    return 0


def _resolve_cells(args) -> "tuple[list[str] | None, bool, str | None] | None":
    """The --cells / --cells-file resolution. ``None`` when the cells file names no cells (the run exits 1)."""
    only = [c.strip() for c in args.cells.split(",") if c.strip()] if args.cells else None
    only_exact, cells_file = False, None
    if only is None:
        cells_path = run_nightly.cells_file_path(args.cells_file, run_nightly.os.environ.get("NIGHTLY_CELLS_FILE"))
        if cells_path is not None:
            only, only_exact, cells_file = run_nightly.read_list(cells_path), True, cells_path.name
            if not only:
                run_nightly.log(f"cells file {cells_path} names no cells; exiting")
                return None
    return only, only_exact, cells_file


def _acquire_lock():
    """Create the runs/state dirs and take the run lock; the held lock file, or None when another run holds it.

    The caller keeps the returned file open for the whole run: closing or collecting it releases the flock."""
    run_nightly.runs_root().mkdir(parents=True, exist_ok=True)
    (run_nightly.ROOT / "state").mkdir(parents=True, exist_ok=True)
    lock = run_nightly.take_lock()
    if lock is None:
        run_nightly.log("another nightly run holds the lock; exiting")
    return lock


def _install_signal_handlers() -> None:
    """Install the SIGTERM/SIGINT/SIGBREAK handlers."""
    for name in ("SIGTERM", "SIGINT", "SIGBREAK"):
        if hasattr(run_nightly.signal, name):
            run_nightly.signal.signal(getattr(run_nightly.signal, name), run_nightly.on_signal)


def _catch_up(args, moment, ctx: dict) -> int:
    """The logon catch-up for a missed night: record it UNAVAILABLE and exit."""
    night = run_nightly.night_of(moment)
    if run_nightly.started_marker(night).exists():
        run_nightly.log(f"catch-up: the night of {night} started; nothing to record")
        return 0
    reason = (f"BotTest console session not active at the scheduled {run_nightly.NIGHT_START} start on {night} "
              f"(the interactive task cannot run without it; recorded at logon {moment.isoformat(timespec='seconds')})")
    run_nightly.wtext(run_nightly.started_marker(night), moment.isoformat(timespec="seconds") + " catch-up\n")
    for branch in ctx["branches"]:
        run_nightly.run_branch(branch, args.parallel, ctx["only"], ctx["only_lanes"], unavailable=reason, date=night,
                               summary_only=True, only_exact=ctx["only_exact"], cells_file=ctx["cells_file"],
                               latency_bands=ctx["latency_bands"], branch_list=ctx["branch_info"], self_update=ctx["self_update_info"])
    return 0


def _start_night(args, moment, ctx: dict) -> None:
    """The scheduled night: start marker, deadline, the branch loop, prune and done."""
    run_nightly.wtext(run_nightly.started_marker(run_nightly.night_of(moment)), moment.isoformat(timespec="seconds") + "\n")
    if run_nightly.RUN_DEADLINE_S:
        run_nightly._run_deadline = run_nightly.time.monotonic() + run_nightly.RUN_DEADLINE_S
    bands = run_nightly.LATENCY_BANDS if ctx["latency_bands"] is None else ctx["latency_bands"]
    run_nightly.log(f"nightly start: branches {ctx['branches']}, steps {run_nightly.STEPS}, parallel {args.parallel}"
                    + (f", latency bands {bands}" if bands else ""))
    for branch in ctx["branches"]:
        if run_nightly._stop.is_set() or run_nightly.note_quiet_lock():
            break
        if run_nightly.cutoff_reached():
            run_nightly.log("morning cutoff reached; no new branch will start")
            break
        run_nightly.run_branch(branch, args.parallel, ctx["only"], ctx["only_lanes"], only_exact=ctx["only_exact"], cells_file=ctx["cells_file"],
                               latency_bands=ctx["latency_bands"], branch_list=ctx["branch_info"], self_update=ctx["self_update_info"])
    if run_nightly.FRESH_TREES:
        run_nightly.prune_trees(ctx["branches"])
    run_nightly.prune_local()
    run_nightly.log("nightly done")


def main() -> int:
    """The nightly CLI entry point."""
    parser = _build_parser()
    args = parser.parse_args()
    _apply_engine_slots(parser, args)
    latency_bands = _parse_latency_bands(parser, args)
    if args.list:
        return _list_cells(args, latency_bands)
    # The self-update re-executes this same script path, so it runs before the
    # branch list is read: the new code decides the night's branches. --list
    # stays a read-only query of a checked-out tree and never updates.
    self_update_info = run_nightly.supplied_self_update_info(
        run_nightly.maybe_self_update(run_nightly.RUNNER_REPO, run_nightly.HERE / "run_nightly.py"))
    branches, branch_info = run_nightly.resolve_branch_list(args.branch, run_nightly.RUNNER_REPO)
    run_nightly.log(f"branch list: {run_nightly.branch_list_text(branch_info)}")
    run_nightly.log(f"self-update: {run_nightly.self_update_text(self_update_info)}")
    resolved = _resolve_cells(args)
    if resolved is None:
        return 1
    only, only_exact, cells_file = resolved
    ctx = {"branches": branches, "branch_info": branch_info, "only": only,
           "only_lanes": [c.strip() for c in args.lanes.split(",") if c.strip()] if args.lanes else None,
           "only_exact": only_exact, "cells_file": cells_file, "latency_bands": latency_bands,
           "self_update_info": self_update_info}
    if run_nightly.note_quiet_lock():
        run_nightly.log("nightly skipped before start because MAC-QUIET.lock is present")
        return 0
    lock = _acquire_lock()
    if lock is None:
        return 1
    try:
        _install_signal_handlers()
        moment = run_nightly.now()
        if args.catch_up:
            _catch_up(args, moment, ctx)
        else:
            _start_night(args, moment, ctx)
    finally:
        lock.close()
    return 0