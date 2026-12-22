"""Cell and lane execution: run_cell, run_cells, lanes.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

from collections import deque
from contextlib import nullcontext
from dataclasses import dataclass
from typing import NamedTuple

import run_nightly
# Coarse longest observed cell times in validated completed nightly archives
# through 2026-11-26. These seed heavy-first scheduling; unknown cells retain
# catalog order. Refresh the outliers when later profiles materially change.
CELL_RUNTIME_HINTS_S = {
    "panel": {
        "jive_kbd": 2553,
        "quester_queue": 2050,
        "jive_kq_four": 1710,
        "jive_dragons": 990,
        "quester_sheep": 910,
        "quester_rune_mysteries": 820,
        "fire_giant_bank": 710,
        "jive_chests": 650,
        "climbing_boots": 645,
        "shop_buyout_nurmof": 600,
        "quester_cook": 560,
        "nav_routes": 550,
        "green_dragon_bank_prepared": 530,
        "green_dragon_bank_default_prepared": 525,
        "fire_giant_bank_prepared": 520,
        "quester_romeo_and_juliet": 500,
        "quester_cook_restart": 490,
        "quester_cook_login": 40,
        "quester_cook_resume": 35,
    },
    "tui": {
        "jive_kbd": 2585,
        "quester_queue": 2030,
        "jive_kq_four": 1430,
        "jive_dragons": 1170,
        "green_dragon_bank_default_prepared": 1080,
        "quester_sheep": 840,
        "quester_rune_mysteries": 830,
        "fire_giant_bank": 770,
        "climbing_boots": 650,
        "shop_buyout_nurmof": 615,
        "nav_routes": 575,
        "fire_giant_camelot_prepared": 560,
        "ardy_fighter_bank": 555,
        "green_dragon_bank": 550,
        "fire_giant_bank_prepared": 550,
        "quester_cook": 540,
        "quester_romeo_and_juliet": 495,
        "quester_cook_restart": 495,
        "quester_cook_login": 47,
        "quester_cook_resume": 40,
    },
}


def _cell_block(result: CellResult, cell_dir: Path, deadline: float, step_name: str) -> CellResult | None:
    """Pre-start gate: quiet lock, morning cutoff, or passed deadline.

    Returns the written result when the cell must not run, else None.
    """
    if run_nightly.note_quiet_lock():
        result.result, result.reason = "UNAVAILABLE", f"MAC-QUIET: {run_nightly._quiet_lock_reason}"
        return run_nightly.write_cell(cell_dir, result)
    if run_nightly.cutoff_reached():
        result.result, result.reason = "NOT_RUN", "morning cutoff reached before this cell started"
        return run_nightly.write_cell(cell_dir, result)
    if run_nightly.time.monotonic() >= deadline:
        result.result = "NOT_RUN"
        result.reason = f"{run_nightly.deadline_text(step_name)} reached before this cell started"
        return run_nightly.write_cell(cell_dir, result)
    return None


class _CellRunFacts(NamedTuple):
    """What one cell attempt produced, for run_cell to fold into the result."""

    gate: object
    exit_code: object
    timed_out: object
    out_text: str
    quiet_stopped: bool
    stderr_text: str
    cut_by_deadline: bool


def _cell_cmd_and_env(frontend: str, binary: Path, cell: str, cell_dir: Path, scratch: Path,
                      *, prefix: str, gate: str | None, opts: dict) -> tuple[list[str], dict]:
    home, tmp = scratch / "home", scratch / "tmp"
    env = run_nightly.cell_env(home, tmp, cell_dir / "evidence", cell, prefix,
                               game_port=opts.get("game_port"),
                               shared_engine_parallel=bool(opts.get("shared_engine_parallel", False)),
                               world=opts.get("world"))
    env["BOT_LIVE_CATALOG_WITNESS"] = str(scratch / "catalog-start.jsonl")
    fn = run_nightly.tui_cmd if frontend == "tui" else run_nightly.panel_cmd
    args = (binary, cell, gate) if frontend == "tui" else (binary, cell)
    cmd = run_nightly.isolated_command(fn(
        *args, game_port=opts.get("game_port"), http_port=opts.get("http_port"),
        engine_host=opts.get("engine_host"), world=opts.get("world")))
    run_nightly.wtext(cell_dir / "command.txt", " ".join(cmd) + "\n")
    return cmd, env


def _run_cell_frontend(frontend: str, binary: Path, cell: str, cell_dir: Path, scratch: Path,
                       prefix: str, *, deadline: float, opts: dict) -> _CellRunFacts:
    """Run one cell attempt, retrying once with --pair-core; return the run facts."""
    gate = None
    quiet_stopped = False
    cut_by_deadline = False
    stdout_name = "tty.log" if frontend == "tui" else "stdout.log"
    while True:
        run_nightly.rmtree(scratch)
        (scratch / "home").mkdir(parents=True)
        (scratch / "tmp").mkdir(parents=True)
        cap = min(run_nightly.cell_cap_s(cell), max(1.0, deadline - run_nightly.time.monotonic()))
        cut_by_deadline = cap < run_nightly.cell_cap_s(cell)
        cmd, env = _cell_cmd_and_env(frontend, binary, cell, cell_dir, scratch,
                                     prefix=prefix, gate=gate, opts=opts)
        if frontend == "tui":
            exit_code, timed_out, out_text, quiet_stopped = run_nightly.run_tui(
                cmd, env, scratch, cell_dir / "stderr.log", cap)
        else:
            exit_code, timed_out, quiet_stopped = run_nightly.run_panel(
                cmd, env, scratch, cell_dir / stdout_name, cell_dir / "stderr.log", cap)
            out_text = run_nightly.rtext(cell_dir / stdout_name)
        stderr_text = run_nightly.rtext(cell_dir / "stderr.log")
        if (not quiet_stopped and frontend == "tui" and gate is None and exit_code != 0
                and run_nightly.PAIR_GATE_REFUSAL in stderr_text):
            gate = "--pair-core"
            continue
        break
    return _CellRunFacts(gate, exit_code, timed_out, out_text, quiet_stopped, stderr_text, cut_by_deadline)


def _cell_session_logs(home: Path, cell_dir: Path) -> str:
    """Copy the frontend's throwaway-HOME logs under cell_dir; return their text."""
    session_text = ""
    bot_dir = home / ".274bot"
    for path in sorted(bot_dir.glob("*.log")) + sorted((bot_dir / "logs").rglob("*")):
        if path.is_file():
            target = cell_dir / "session-logs" / path.relative_to(bot_dir)
            target.parent.mkdir(parents=True, exist_ok=True)
            run_nightly.shutil.copyfile(path, target)
            session_text += run_nightly.rtext(target) + "\n"
    return session_text


def _cell_receipt(result: CellResult, cell: str, frontend: str, combined: str, facts: _CellRunFacts,
                  *, scratch: Path, cell_dir: Path) -> None:
    """Apply the cell outcome and write the receipt, attaching the catalog witness on a clean PASS."""
    receipt = run_nightly.apply_cell_outcome(result, cell, frontend, combined, facts.stderr_text, facts.out_text,
                                             facts.timed_out, facts.cut_by_deadline, run_nightly.cell_cap_s(cell))
    if receipt is None:
        return
    receipt.pop("catalog_card", None)
    if result.result == "PASS" and facts.exit_code == 0 and not facts.timed_out:
        witness = run_nightly.read_catalog_start_witness(scratch / "catalog-start.jsonl")
        if witness is not None:
            receipt["catalog_card"] = witness
    run_nightly.wtext(cell_dir / "receipt.json", run_nightly.json.dumps(receipt, indent=1) + "\n")


def run_cell(cell: str, frontend: str, binary: Path, run_dir: Path, work: Path, *args, **kwargs) -> CellResult:
    base, deadline = args[0], args[1]
    name_prefix = kwargs.get("name_prefix")
    root_name = kwargs.get("root_name")
    step = kwargs.get("step")
    result = run_nightly.CellResult(**{**run_nightly.asdict(base), "cell": cell, "frontend": frontend,
                          "renderer": "gpu" if run_nightly.GPU_CELLS.search(cell) else "cpu"})
    cell_dir = (run_dir / root_name / cell) if root_name else run_nightly.cells_root(run_dir, frontend) / cell
    cell_dir.mkdir(parents=True, exist_ok=True)
    blocked = _cell_block(result, cell_dir, deadline, step or frontend)
    if blocked is not None:
        return blocked
    scratch = work / frontend / cell
    prefix = name_prefix or (run_nightly.PANEL_NAME_PREFIX if frontend == "panel" else run_nightly.NAME_PREFIX)
    started = run_nightly.time.monotonic()
    result.started = run_nightly.now_iso()
    engine = (run_nightly.lockstep_world(work, cell_dir, deadline)
              if run_nightly.uses_lockstep(cell, step) else nullcontext())
    try:
        with engine as world:
            if world is not None and _cell_block(result, cell_dir, deadline, step or frontend) is not None:
                return result
            facts = _run_cell_frontend(frontend, binary, cell, cell_dir, scratch, prefix,
                                       deadline=deadline, opts={**kwargs, "world": world})
    except run_nightly.LockstepError as error:
        result.result, result.reason = "UNAVAILABLE", str(error)
        result.wall_s = round(run_nightly.time.monotonic() - started, 1)
        return run_nightly.write_cell(cell_dir, result)
    return _finish_cell_run(result, cell, frontend, cell_dir, scratch, facts, started=started)


def _finish_cell_run(result: CellResult, cell: str, frontend: str, cell_dir: Path,
                     scratch: Path, facts: _CellRunFacts, *, started: float) -> CellResult:
    result.gate = facts.gate
    result.wall_s = round(run_nightly.time.monotonic() - started, 1)
    result.exit_code = facts.exit_code
    if frontend == "tui":
        run_nightly.wtext(cell_dir / "tty.log", facts.out_text)
    combined = facts.stderr_text + "\n" + _cell_session_logs(scratch / "home", cell_dir) + "\n" + facts.out_text
    if facts.quiet_stopped:
        result.result, result.reason = "UNAVAILABLE", f"MAC-QUIET: {run_nightly._quiet_lock_reason}"
    else:
        _cell_receipt(result, cell, frontend, combined, facts, scratch=scratch, cell_dir=cell_dir)
    run_nightly.rmtree(scratch)
    return run_nightly.write_cell(cell_dir, result)


@dataclass
class CellBatch:
    frontend: str
    binary: Path
    cells: list[str]
    deadline: float
    rows: list[CellResult]
    finished: float | None = None
    active: int = 0


def run_cells(frontend: str, binary: Path, cells: list[str], run_dir: Path, work: Path, *args, **kwargs) -> list[CellResult]:
    """Single-step entry point, including proxy-backed latency bands."""
    base, parallel, deadline, branch = args
    batch = CellBatch(frontend, binary, cells, deadline, [])
    run_cell_batches({frontend: batch}, run_dir, work, base, parallel, branch, **kwargs)
    return batch.rows


def _cell_queues(batches: dict, step: str | None) -> dict:
    """One ordered queue per frontend and engine kind, so a busy slot cannot block independent work."""
    queues = {}
    for frontend, batch in batches.items():
        hints = run_nightly.CELL_RUNTIME_HINTS_S.get(frontend, {})
        for index, cell in enumerate(run_nightly.schedule_cells(batch.cells, frontend)):
            key = (frontend, run_nightly.uses_lockstep(cell, step))
            if key not in queues:
                queues[key] = deque()
            queues[key].append((-hints.get(cell, 0), index, cell))
    return queues


def _select_next(queues: dict, batches: dict, slot_available: bool, pending=(), shared_engine=False):
    """Choose the heaviest runnable entry, scanning past shared-engine duplicates.

    On a single shared engine a queued cell whose name is already active
    would contend with the running copy for the same world resources, so it
    is skipped in favour of any independent cell behind it. When every
    remaining entry conflicts and something is still pending, return None
    so the caller collects the running copy first; the duplicate then runs
    immediately, with no contention. Dedicated slots and lockstep worlds
    are isolated, so they never conflict.
    """
    active_shared = set()
    if shared_engine and pending:
        active_shared = {cell for _batch, _leased, cell, shared in pending.values() if shared}
    best = None
    for key, queue in queues.items():
        if not (slot_available or key[1]):
            continue
        if key[0] == "panel" and batches["panel"].active >= max(1, run_nightly.PANEL_PARALLEL):
            continue
        conflicts = shared_engine and not key[1] and bool(active_shared)
        for position, entry in enumerate(queue):
            if conflicts and entry[2] in active_shared:
                continue
            if best is None or entry[:2] < best[2][:2]:
                best = (key, position, entry)
    return best


def _next_queue(queues: dict, batches: dict, slot_available: bool, pending=(), shared_engine=False):
    """Choose the heaviest runnable queue, alternating frontends on equal estimates."""
    selected = _select_next(queues, batches, slot_available, pending, shared_engine)
    return selected[0] if selected is not None else None


def run_cell_batches(batches: dict, run_dir: Path, work: Path, base: CellResult, parallel: int, branch: str,
                     **opts) -> None:
    """Dispatch both frontends under a single worker budget and exclusive slot leases."""
    engine_slots = opts.get("engine_slots")
    game_port = opts.get("game_port")
    if engine_slots is None and game_port is None:
        engine_slots = run_nightly.ENGINE_SLOTS
    free = list(engine_slots or ())
    step, label = opts.get("step"), opts.get("label")
    queues = _cell_queues(batches, step)
    pending = {}
    parallel = max(1, parallel)
    run_nightly.log(f"{branch}: {label or '+'.join(batches)}: running {sum(map(len, queues.values()))} cells, "
                    f"up to {parallel} in parallel, {len(free)} dedicated slots")
    ctx = {"run_dir": run_dir, "work": work, "base": base, "parallel": parallel,
           "engine_slots": engine_slots, "game_port": game_port,
           "name_prefix": opts.get("name_prefix"), "root_name": opts.get("root_name"), "step": step}
    with run_nightly.concurrent.futures.ThreadPoolExecutor(max_workers=parallel) as pool:
        while queues or pending:
            _dispatch_ready(pool, queues, batches, pending, free, ctx)
            if pending:
                _collect_done(pending, free, branch, label)


def _dispatch_ready(pool, queues: dict, batches: dict, pending: dict, free: list, ctx: dict) -> None:
    while queues and len(pending) < ctx["parallel"]:
        selected = _select_next(queues, batches, not ctx["engine_slots"] or bool(free),
                                pending, not ctx["engine_slots"])
        if selected is None:
            return
        key, position, entry = selected
        if run_nightly.cutoff_reached():
            _cutoff_queues(queues, batches, ctx["run_dir"], ctx["base"], ctx["root_name"])
            return
        frontend, isolated = key
        batch = batches[frontend]
        cell = entry[2]
        queues[key].remove(entry)
        if not queues[key]:
            del queues[key]
        leased = free.pop(0) if free and not isolated else None
        kwargs = _cell_call_kwargs(leased, ctx["game_port"], ctx["name_prefix"],
                                   ctx["root_name"], ctx["step"], ctx["parallel"] > 1)
        future = pool.submit(run_nightly.run_cell, cell, frontend, batch.binary, ctx["run_dir"],
                             ctx["work"], ctx["base"], batch.deadline, **kwargs)
        batch.active += 1
        pending[future] = (batch, leased, cell, leased is None and not isolated)


def _collect_done(pending: dict, free: list, branch: str, label: str | None) -> None:
    completed, _ = run_nightly.concurrent.futures.wait(pending, return_when=run_nightly.concurrent.futures.FIRST_COMPLETED)
    for future in completed:
        batch, leased, _cell, _shared = pending.pop(future)
        if leased is not None:
            free.append(leased)
        batch.active -= 1
        outcome = future.result()
        batch.rows.append(outcome)
        batch.finished = run_nightly.time.monotonic()
        run_nightly.log(f"{branch}: {label or batch.frontend}: {outcome.cell} {outcome.result} "
                        f"({run_nightly.fmt_s(outcome.wall_s)})")


def _cutoff_queues(queues: dict, batches: dict, run_dir: Path, base: CellResult, root_name: str | None) -> None:
    reason = "morning cutoff reached before this cell started"
    run_nightly.log(f"{base.branch}: morning cutoff reached; remaining cells will not start")
    for (frontend, _), queue in queues.items():
        batch = batches[frontend]
        rows, _ = run_nightly.cell_rows(frontend, [cell for _, _, cell in queue], run_dir, base,
                                        {}, None, reason, root_name=root_name)
        batch.rows.extend(rows)
        batch.finished = run_nightly.time.monotonic()
    queues.clear()


def _cell_call_kwargs(leased, game_port, name_prefix, root_name, step, parallel: bool) -> dict:
    kwargs = {"game_port": game_port, "name_prefix": name_prefix, "root_name": root_name, "step": step}
    if leased is not None:
        kwargs.update(engine_host=leased[0], game_port=leased[1], http_port=leased[2])
    elif parallel and run_nightly.JOB == "quest":
        kwargs["shared_engine_parallel"] = True
    return kwargs


def _lane_verdict(result: LaneResult, text: str, timed_out: bool, exit_code: int | None) -> None:
    """Set the lane's result, test totals and first failure from its cargo log."""
    sums = [tuple(int(n) for n in match) for match in run_nightly.TEST_RESULT.findall(text)]
    if sums:
        result.tests = {"passed": sum(s[0] for s in sums), "failed": sum(s[1] for s in sums),
                        "ignored": sum(s[2] for s in sums)}
    result.failed_tests = run_nightly.TEST_FAILED.findall(text)[:100]
    if timed_out:
        result.result = "TIMEOUT"
        result.first_failure = "lanes step deadline reached while this lane ran"
    elif run_nightly.note_quiet_lock():
        result.result, result.reason = "NOT_RUN", run_nightly._quiet_lock_reason
    elif run_nightly._stop.is_set():
        result.result, result.reason = "NOT_RUN", "run interrupted while this lane ran"
    else:
        result.result = "PASS" if exit_code == 0 else "FAIL"
        if result.result == "FAIL":
            errors = [line for line in text.splitlines() if line.startswith(("error", "Error"))]
            result.first_failure = (f"{len(result.failed_tests)} failed test(s): {', '.join(result.failed_tests[:5])}"
                                    if result.failed_tests else (errors[0][:400] if errors else run_nightly.first_failure_line(text)))


def run_lane(name: str, args: list[str], extra: dict, tree: Path, target: Path, run_dir: Path, *,
             work: Path, base: LaneResult, deadline: float) -> LaneResult:
    result = run_nightly.LaneResult(**{**run_nightly.asdict(base), "lane": name, "command": "cargo " + " ".join(args)})
    lane_dir = run_dir / "lanes" / name
    lane_dir.mkdir(parents=True, exist_ok=True)
    if run_nightly._stop.is_set():
        result.result, result.reason = "NOT_RUN", "run interrupted before this lane started"
        return run_nightly.write_lane(lane_dir, result)
    if run_nightly.note_quiet_lock():
        result.result, result.reason = "NOT_RUN", run_nightly._quiet_lock_reason
        return run_nightly.write_lane(lane_dir, result)
    if run_nightly.time.monotonic() >= deadline:
        result.result = "NOT_RUN"
        result.reason = f"{run_nightly.deadline_text('lanes')} reached before this lane started"
        return run_nightly.write_lane(lane_dir, result)
    scratch = work / "lanes" / name
    run_nightly.rmtree(scratch)
    home, tmp = scratch / "home", scratch / "tmp"
    tmp.mkdir(parents=True)
    # The decoded snapshot the client tests unpack against, as a private copy.
    run_nightly.seed_lane_home(home)
    home.mkdir(parents=True, exist_ok=True)
    cargo_log = lane_dir / "cargo.log"
    result.started = run_nightly.now_iso()
    started = run_nightly.time.monotonic()
    timed_out = False
    exit_code = None
    try:
        exit_code = run_nightly.run(["cargo", *args], cwd=tree, env=run_nightly.lane_env(home, tmp, target, extra), log_to=cargo_log,
                        check=False, timeout=max(1.0, deadline - run_nightly.time.monotonic())).returncode
    except run_nightly.QuietLockError as error:
        result.result, result.reason = "NOT_RUN", str(error)
    except run_nightly.subprocess.TimeoutExpired:
        timed_out = True
    result.wall_s = round(run_nightly.time.monotonic() - started, 1)
    result.exit_code = exit_code
    text = run_nightly.rtext(cargo_log)
    _lane_verdict(result, text, timed_out, exit_code)
    run_nightly.rmtree(scratch)
    return run_nightly.write_lane(lane_dir, result)


def write_lane(lane_dir: Path, result: LaneResult) -> LaneResult:
    run_nightly.wtext(lane_dir / "result.json", run_nightly.json.dumps(run_nightly.asdict(result), indent=1) + "\n")
    return result


def run_lanes(tree: Path, run_dir: Path, work: Path, base: LaneResult, deadline: float, *args) -> list[LaneResult]:
    branch, only = args[0], args[1]
    target = run_nightly.ROOT / "target" / f"{run_nightly.slug(branch)}-ci"
    results = []
    for name, args, extra in run_nightly.lane_list(tree, require_generated=True):
        if only and name not in only:
            continue
        lane_dir = run_dir / "lanes" / name
        if run_nightly.cutoff_reached():
            outcome = run_nightly.write_lane(lane_dir, run_nightly.LaneResult(**{
                **run_nightly.asdict(base), "lane": name, "result": "NOT_RUN",
                "command": "cargo " + " ".join(args),
                "reason": "morning cutoff reached before this lane started",
            }))
            run_nightly.log(f"{branch}: lanes: morning cutoff reached before {name}; lane not started")
        else:
            outcome = run_nightly.run_lane(name, args, extra, tree, target, run_dir, work=work, base=base, deadline=deadline)
        results.append(outcome)
        run_nightly.log(f"{branch}: lanes: {name} {outcome.result} ({run_nightly.fmt_s(outcome.wall_s)})")
    return results


def _lane_pack(tree: Path | None, require_generated: bool) -> str:
    """The nav pack for lanes: the tested tree's generated pack, or the fixture."""
    if tree is None or not (tree / "tools/local-data/build.py").is_file():
        return str(run_nightly.NAV_FIXTURE)
    outputs = run_nightly.tree_required_outputs(tree, str(run_nightly.REVISION))
    if require_generated:
        for output in outputs:
            path = tree / output
            if not path.is_file():
                raise RuntimeError(f"local-data generator omitted required output: {path}")
    for output in outputs:
        if output.endswith(".navpack"):
            return str(tree / output)
    return str(tree / outputs[0])


def _generated_inputs(env: dict, tree: Path) -> None:
    """Add the post-ADR local-data inputs and the Bun path to `env` in place."""
    inputs = run_nightly.local_data_environment(tree, tree / "target")
    for revision in ("274", "289"):
        for kind in ("ENGINE", "CONTENT"):
            env[f"RS2VM_{kind}_{revision}"] = inputs[f"GAME_DATA_{revision}_{kind}"]
    env["ISOLATED_289_ENGINE_DIR"] = inputs["GAME_DATA_289_ENGINE"]
    env["ISOLATED_289_CONTENT_DIR"] = inputs["GAME_DATA_289_CONTENT"]
    bun = run_nightly.os.environ.get("BUN_EXECUTABLE") or run_nightly.shutil.which("bun")
    if not bun:
        raise RuntimeError("missing local-data input RS2VM_BUN: no Bun executable is configured")
    bun_path = run_nightly.Path(bun).expanduser().resolve()
    if not bun_path.is_file():
        raise RuntimeError(f"missing local-data input RS2VM_BUN: {bun_path}")
    env["RS2VM_BUN"] = str(bun_path)


def lane_asset_env(tree: Path | None = None, *, require_generated: bool = True) -> dict:
    """Return local test inputs, choosing assets from the tested tree's format.

    Post-ADR trees use their generated pack and exact local-data roots. Legacy
    trees keep the configured reference fixture and do not receive these roots.
    """
    generated_tree = tree is not None and (tree / "tools/local-data/build.py").is_file()
    pack = _lane_pack(tree, require_generated)
    env = {
        "NAV_PACK": pack,
        "WORLD_NAV_PACK": pack,
        "NAV_ARRIVAL_PACK": pack,
        "ENGINE_DIR": str(run_nightly.ENGINE_PRISTINE / "engine"),
        "WORLD_ENGINE_DIR": str(run_nightly.ENGINE_PRISTINE / "engine"),
    }
    for source, target in (
        ("NIGHTLY_FROZEN_CATALOG", "RS2B0T"),
        ("NIGHTLY_CATALOGS_ROOT", "RS2B0T_CATALOGS_ROOT"),
        ("NIGHTLY_MULTIWAY_CSV", "BOT_NAV_CONTENT_DIR_MULTIWAY_CSV"),
    ):
        value = run_nightly.os.environ.get(source) or run_nightly.os.environ.get(target)
        if value:
            env[target] = value
    if run_nightly.snapshot_ready():
        env["BOT_NAV_SNAPSHOT_ROOT"] = str(run_nightly.NAV_SNAPSHOT)
    if run_nightly.INSPECT_BASELINE.is_file():
        env["T5W_INSPECT_CAPTURE_BASELINE"] = str(run_nightly.INSPECT_BASELINE)
    if generated_tree:
        _generated_inputs(env, tree)
    return env


def seed_lane_home(home: Path, snapshot_root: Path | None = None, fallback_root: Path | None = None) -> int:
    """Copy decoded cache snapshots into one lane HOME. Return the count.

    The client tests read `$HOME/.274bot/unpack/<cache hash>`. The first
    source is the nightly snapshot folder. The build step creates that
    folder after the lanes step on a new host. The fallback then copies
    the 16-hex folders from the runner user's own `unpack-289`, as the
    Linux merge-check script seeds its test homes. Each copy is private.
    """
    if snapshot_root is None:
        snapshot_root = run_nightly.NAV_SNAPSHOT
    if fallback_root is None:
        fallback_root = run_nightly.Path.home() / ".274bot" / "unpack-289"
    unpack = home / ".274bot" / "unpack"
    copied = 0
    for snapshot in sorted(snapshot_root.glob("*/versionlist")):
        run_nightly.shutil.copytree(snapshot.parent, unpack / snapshot.parent.name)
        copied += 1
    if copied == 0 and fallback_root.is_dir():
        for snapshot in sorted(fallback_root.iterdir()):
            if snapshot.is_dir() and run_nightly.re.fullmatch(r"[0-9a-f]{16}", snapshot.name):
                run_nightly.shutil.copytree(snapshot, unpack / snapshot.name)
                copied += 1
    return copied


def lane_list(tree: Path | None, *, require_generated: bool = True) -> list[tuple[str, list[str], dict]]:
    """The Windows platform gate's lane set (gate.ps1), run with the GPU on.

    `test-panel-memory` runs every panel target, including the `ime_frame`
    integration test that needs an interactive desktop (the console session).
    `cargo fmt` runs per crate: a workspace-root fmt hits OS error 206 on Windows.
    """
    assets = run_nightly.lane_asset_env(tree, require_generated=require_generated)
    contract_lanes = run_nightly.tree_lanes(tree)
    if contract_lanes is not None:
        return [(lane["name"], list(lane["args"]),
                 assets if lane["name"].startswith("test-") else {}) for lane in contract_lanes]
    # The runner follows dev, but a night also tests release branches
    # that predate the S1 script-js split. The script-load lane must
    # name the crate the tested tree has: script-js after S1, or
    # script with its load feature before it. No tree (rows for a
    # night that never got sources) keeps the current layout.
    if tree is None or (tree / "crates" / "script-js" / "Cargo.toml").is_file():
        script_load = ["test", "--locked", "-p", "script-js", "--tests", "--no-fail-fast"]
    else:
        script_load = ["test", "--locked", "-p", "script", "--features", "load", "--tests",
                       "--no-fail-fast"]
    lanes = [
        ("build", ["build", "--locked", "--workspace", "--all-targets", "--features", run_nightly.GATE_FEATURES], {}),
        ("build-vendor", ["build", "--locked", "-p", "client"], {}),
        ("clippy", ["clippy", "--locked", "--workspace", "--all-targets", "--features", run_nightly.GATE_FEATURES,
                    "--", "-D", "warnings"], {}),
        ("clippy-vendor", ["clippy", "--locked", "-p", "client", "--all-targets", "--", "-D", "warnings"], {}),
        ("test-workspace", ["test", "--locked", "--workspace", "--no-fail-fast"], assets),
        ("test-vendor", ["test", "--locked", "-p", "client", "--no-fail-fast"], assets),
        ("test-script-load", script_load, assets),
        ("test-script-no-default", ["test", "--locked", "-p", "script", "--no-default-features",
                                    "--no-fail-fast"], assets),
        ("test-host-memory", ["test", "--locked", "-p", "host", "--features", "memory-profile",
                                   "--no-fail-fast"], assets),
        ("test-host-memory-no-alloc", ["test", "--locked", "-p", "host", "--features",
                                            "memory-profile-no-alloc", "--lib", "--no-fail-fast"], assets),
        ("test-host-performance", ["test", "--locked", "-p", "host", "--features", "performance-profile",
                                   "--no-fail-fast"], assets),
        ("test-panel-memory", ["test", "--locked", "-p", "panel", "--features", "memory-profile",
                               "--no-fail-fast"], assets),
        ("test-panel-render-diagnostics", ["test", "--locked", "-p", "panel", "--features",
                                           "render-diagnostics", "--lib", "--no-fail-fast"], assets),
        ("test-tui-memory", ["test", "--locked", "-p", "tui", "--features", "memory-profile", "--no-fail-fast"], assets),
    ]
    if tree is not None:
        for manifest in sorted(tree.glob("crates/*/Cargo.toml")):
            lanes.append((f"fmt-{manifest.parent.name}", ["fmt", "--manifest-path", str(manifest), "--", "--check"], {}))
    return lanes


def lane_env(home: Path, tmp: Path, target: Path, extra: dict) -> dict:
    env = dict(run_nightly.os.environ)
    for name in ("NAV_PACK", "WORLD_NAV_PACK", "NAV_ARRIVAL_PACK", "ENGINE_DIR", "WORLD_ENGINE_DIR", "LIVE",
                 "BOT_NAV_SNAPSHOT_ROOT", "T5W_INSPECT_CAPTURE_BASELINE", "T5W_INSPECT_CAPTURE_OUT", "SKIP_GPU",
                 "BOT_CPU", "CARGO_TARGET_DIR", "QUESTER_TICK_MS", "ISOHOME_DIR"):
        env.pop(name, None)
    env.update(run_nightly.private_dirs(home, tmp))
    env.update(CARGO_TARGET_DIR=str(target), SCCACHE_DIR=str(run_nightly.ROOT / "sccache"),
               BOT_NAV_BUILD="skip", CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0",
               CARGO_TERM_COLOR="never", **extra)
    if run_nightly.ISOHOME:
        env["ISOHOME_DIR"] = str(home)
    return env
