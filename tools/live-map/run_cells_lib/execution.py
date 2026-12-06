"""Cell execution: precompile phase, per-cell passes, and parallel scheduling."""
from __future__ import annotations

import concurrent.futures
import hashlib
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, NamedTuple

import live_map
import run_cells
from run_cells_lib.cargo import _cargo_test_precompile, _precompile_failure_message
from run_cells_lib.cellsel import build_cell_env
from run_cells_lib.gate import _CellExecutionGate
from run_cells_lib.models import CellEnvRequest, RunOptions, RunResult, UpstreamCaseResult
from run_cells_lib.paths_env import stage_panel_unpack
from run_cells_lib.prefixes import _cell_prefixes, _cell_priority, is_exclusive_cell
from run_cells_lib.upstream import _utc_now, read_upstream_verdict


@dataclass
class _CellRunContext:
    """Shared state for one run_all invocation."""

    cells: list[live_map.Cell]
    prefixes: list[tuple[str, str | None]]
    evidence_root: Path
    passes: int
    repo: Path
    engine_game_port: int
    engine_http_port: int
    quest_game_port: int
    quest_http_port: int
    defaults: dict[str, str] | None
    catalog_root: str | None
    unpack_source: str | None
    upstream_manifest: live_map.UpstreamManifest | None
    upstream_cases: tuple[live_map.UpstreamCase, ...]
    upstream_archive: Path | None
    upstream_ready: bool
    head: str
    run_fn: Callable[..., tuple[int, str, str, int]]
    precompile_failures: dict[int, str]
    jobs: int


@dataclass
class _PassLayout:
    """Directory layout for one pass of one cell."""

    live_dir: Path
    pass_cache_dir: Path
    client_dir: Path
    panel_home: Path


class _PreparedPass(NamedTuple):
    """Environment and paths prepared for one pass."""

    env: dict[str, str]
    command: str
    upstream_output: Path | None
    unpack_record: str | None
    pass_dir: Path
    live_dir: Path


@dataclass
class _PassRecord:
    """Outcome values recorded in a pass receipt."""

    command: str
    start: str
    end: str
    duration: int
    exit_code: int
    log_path: Path
    live_dir: Path
    env: dict[str, str]
    unpack_record: str | None
    upstream_output: Path | None


def run_one_cell(
    *,
    cell: live_map.Cell,
    repo: Path,
    env: dict[str, str],
    command: str,
    log_path: Path,
) -> tuple[int, str, str, int]:
    import time

    log_path.parent.mkdir(parents=True, exist_ok=True)
    start = _utc_now()
    begin = time.monotonic()
    with log_path.open("w", encoding="utf-8") as stream:
        result = subprocess.run(
            ["bash", "-lc", command],
            cwd=str(repo),
            env=env,
            stdout=stream,
            stderr=subprocess.STDOUT,
            check=False,
            text=True,
        )
    duration = int(time.monotonic() - begin)
    return result.returncode, start, _utc_now(), duration


def run_one_cell_by_args(**kwargs) -> tuple[int, str, str, int]:  # pragma: no cover
    return run_one_cell(**kwargs)


def write_receipt(path: Path, fields: dict[str, str]) -> None:
    order = (
        "cell",
        "pass",
        "repo",
        "head",
        "prefix",
        "command",
        "start_utc",
        "end_utc",
        "duration_seconds",
        "exit_code",
        "log",
        "evidence_dir",
        "catalog_root",
        "isohome_dir",
    )
    lines = [f"{key}={fields[key]}" for key in order if key in fields]
    for key in sorted(set(fields) - set(order)):
        lines.append(f"{key}={fields[key]}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def format_summary(
    results: list[RunResult],
    *,
    repo: str,
    head: str,
    prefix: str,
    evidence: str,
) -> str:
    lines = [
        "Live-cell run summary",
        f"repo={repo} head={head} prefix={prefix} evidence={evidence}",
        "",
        "| cell | pass | exit | seconds | start_utc | end_utc | log |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for item in results:
        lines.append(
            f"| {item.cell} | {item.passed_pass} | {item.exit_code} | "
            f"{item.duration_seconds} | {item.start_utc} | {item.end_utc} | "
            f"{item.log_path} |"
        )
    for item in results:
        lines.append("")
        lines.append(f"{item.cell} pass {item.passed_pass} command={item.command}")
        lines.append(f"{item.cell} pass {item.passed_pass} start_utc={item.start_utc}")
        lines.append(f"{item.cell} pass {item.passed_pass} end_utc={item.end_utc}")
        for case in item.upstream_results:
            reason = case.reason.replace("\n", " ").replace("\r", " ")
            classification = case.classification or ""
            lines.append(
                f"  upstream {case.id} verdict={case.verdict} "
                f"class={case.gate_class} seconds={case.seconds:g} "
                f"classification={classification} reason={reason}"
            )
    passed = sum(1 for item in results if item.exit_code == 0)
    lines.append("")
    lines.append(f"passed {passed}/{len(results)}")
    return "\n".join(lines)


def _validate_run_options(cells: list[live_map.Cell], options: RunOptions) -> None:
    if options.jobs < 1:
        raise live_map.MapError("run-cells: jobs must be at least 1")
    if options.jobs > 1 and len({cell.name for cell in cells}) != len(cells):
        raise live_map.MapError("run-cells: parallel runs cannot contain duplicate cell names")


def _upstream_ready(options: RunOptions, cells: list[live_map.Cell]) -> bool:
    has_upstream_runner = any(
        cell.name == live_map.UPSTREAM_RUNNER_CELL for cell in cells
    )
    ready = (
        options.upstream_manifest is not None
        and bool(options.upstream_cases)
        and options.upstream_archive is not None
    )
    if has_upstream_runner and options.runner is None and not ready:
        raise live_map.MapError(
            "run-cells: the upstream runner needs metadata, UEP_CASES, and UEP_UPSTREAM"
        )
    return ready


def _build_request(
    context: _CellRunContext,
    index: int,
    cell: live_map.Cell,
    layout: _PassLayout,
) -> CellEnvRequest:
    return CellEnvRequest(
        cell_name=cell.name,
        cell_command=cell.command,
        prefix=context.prefixes[index][0],
        live_evidence_dir=str(layout.live_dir),
        bot_cache_dir=str(layout.pass_cache_dir),
        client_unpack_dir=str(layout.client_dir),
        bot_unpack_dir=str(layout.client_dir),
        panel_home=str(layout.panel_home),
        repo=str(context.repo),
        engine_game_port=context.engine_game_port,
        engine_http_port=context.engine_http_port,
        quest_game_port=context.quest_game_port,
        quest_http_port=context.quest_http_port,
        defaults=context.defaults,
        catalog_root=context.catalog_root,
        partner_prefix=context.prefixes[index][1],
    )


def _precompile_cell_entry(
    context: _CellRunContext, index: int, cell: live_map.Cell, head: str
) -> tuple[tuple[str, ...], str] | None:
    pass_dir = context.evidence_root / cell.name / "pass1"
    live_dir = pass_dir / "evidence"
    pass_cache_dir = live_dir / "cache-289"
    client_dir = context.evidence_root / cell.name / "client-unpack"
    panel_home = pass_dir / "panel-home"
    layout = _PassLayout(live_dir, pass_cache_dir, client_dir, panel_home)
    request = _build_request(context, index, cell, layout)
    env, command = build_cell_env(request)
    precompile = _cargo_test_precompile(command)
    if precompile is None:
        return None
    key, precompile_command = precompile
    if cell.name == live_map.UPSTREAM_RUNNER_CELL:
        env.update(
            {
                "UEP_CASES": ",".join(case.id for case in context.upstream_cases),
                "UEP_UPSTREAM": str(context.upstream_archive),
                "UEP_OUTPUT": str(live_dir / "upstream-precompile"),
                "UEP_HOST_COMMIT": head,
            }
        )
    return key, (cell, env, precompile_command)


def _record_precompile_failures(
    context: _CellRunContext,
    cell_build_keys: dict[int, tuple[str, ...]],
    key: tuple[str, ...],
    message: str,
) -> None:
    for cell_index, cell_key in cell_build_keys.items():
        if cell_key == key:
            context.precompile_failures[cell_index] = message


def _run_precompile_job(
    context: _CellRunContext,
    key: tuple[str, ...],
    cell: live_map.Cell,
    env: dict[str, str],
    command: str,
    cell_build_keys: dict[int, tuple[str, ...]],
) -> None:
    digest = hashlib.sha256(repr(key).encode("utf-8")).hexdigest()[:12]
    log_path = context.evidence_root / "precompile" / f"{digest}.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    try:
        with log_path.open("w", encoding="utf-8") as stream:
            result = subprocess.run(
                ["bash", "-lc", command],
                cwd=str(context.repo),
                env=env,
                stdout=stream,
                stderr=subprocess.STDOUT,
                check=False,
                text=True,
            )
        if result.returncode != 0:
            message = _precompile_failure_message(
                log_path, f"exit code {result.returncode}"
            )
            _record_precompile_failures(context, cell_build_keys, key, message)
    except Exception as error:
        message = _precompile_failure_message(log_path, str(error))
        _record_precompile_failures(context, cell_build_keys, key, message)


def _precompile_phase(context: _CellRunContext, head: str) -> None:
    precompile_jobs: dict[
        tuple[str, ...], tuple[live_map.Cell, dict[str, str], str]
    ] = {}
    cell_build_keys: dict[int, tuple[str, ...]] = {}
    for index, cell in enumerate(context.cells):
        entry = _precompile_cell_entry(context, index, cell, head)
        if entry is None:
            continue
        key, (job_cell, env, command) = entry
        precompile_jobs.setdefault(key, (job_cell, env, command))
        cell_build_keys[index] = key
    for key, (cell, env, command) in precompile_jobs.items():
        _run_precompile_job(context, key, cell, env, command, cell_build_keys)


def _prepare_pass(
    context: _CellRunContext,
    index: int,
    cell: live_map.Cell,
    passed_pass: int,
) -> _PreparedPass:
    pass_dir = context.evidence_root / cell.name / f"pass{passed_pass}"
    live_dir = pass_dir / "evidence"
    panel_home = pass_dir / "panel-home"
    pass_cache_dir = live_dir / "cache-289"
    client_dir = context.evidence_root / cell.name / "client-unpack"
    cache_dir = context.evidence_root / cell.name / "cache-289"
    live_dir.mkdir(parents=True, exist_ok=True)
    panel_home.mkdir(parents=True, exist_ok=True)
    (live_dir / "tui").mkdir(parents=True, exist_ok=True)
    (live_dir / "home").mkdir(parents=True, exist_ok=True)
    shutil.copytree(cache_dir, pass_cache_dir, symlinks=False)
    unpack_record: str | None = None
    if context.unpack_source is not None and "PANEL_LIVE_HOME" in cell.command:
        unpack_record = stage_panel_unpack(panel_home, context.unpack_source)
    layout = _PassLayout(live_dir, pass_cache_dir, client_dir, panel_home)
    request = _build_request(context, index, cell, layout)
    env, command = build_cell_env(request)
    upstream_output: Path | None = None
    if cell.name == live_map.UPSTREAM_RUNNER_CELL and context.upstream_ready:
        if context.upstream_manifest is None or context.upstream_archive is None:
            raise live_map.MapError(
                "run-cells: upstream runner inputs were not resolved"
            )
        upstream_output = Path(
            tempfile.mkdtemp(prefix="upstream-", dir=live_dir)
        )
        env.update(
            {
                "UEP_CASES": ",".join(case.id for case in context.upstream_cases),
                "UEP_UPSTREAM": str(context.upstream_archive),
                "UEP_OUTPUT": str(upstream_output.resolve()),
                "UEP_HOST_COMMIT": context.head,
            }
        )
    if index in context.precompile_failures:
        raise RuntimeError(context.precompile_failures[index])
    return _PreparedPass(
        env=env,
        command=command,
        upstream_output=upstream_output,
        unpack_record=unpack_record,
        pass_dir=pass_dir,
        live_dir=live_dir,
    )


def _handle_upstream_verdict(
    context: _CellRunContext,
    exit_code: int,
    log_path: Path,
    upstream_output: Path | None,
) -> tuple[int, tuple[UpstreamCaseResult, ...]]:
    upstream_results: tuple[UpstreamCaseResult, ...] = ()
    try:
        if (
            upstream_output is None
            or context.upstream_manifest is None
            or context.upstream_archive is None
        ):
            raise live_map.MapError(
                "run-cells: upstream verdict sink inputs were not configured"
            )
        upstream_results = read_upstream_verdict(
            upstream_output / "verdict.json",
            manifest=context.upstream_manifest,
            cases=context.upstream_cases,
            upstream_archive=context.upstream_archive,
            host_commit=context.head,
        )
        if exit_code == 0 and any(
            case.gate_class == "gating" and case.verdict != "PASS"
            for case in upstream_results
        ):
            exit_code = 1
    except live_map.MapError as error:
        exit_code = 1
        with log_path.open("a", encoding="utf-8") as stream:
            stream.write(f"\nverdict sink error: {error}\n")
    return exit_code, upstream_results


def _receipt_fields(
    context: _CellRunContext,
    cell: live_map.Cell,
    cell_prefix: str,
    passed_pass: int,
    record: _PassRecord,
) -> dict[str, str]:
    receipt_fields: dict[str, str] = {
        "cell": cell.name,
        "pass": str(passed_pass),
        "repo": str(context.repo),
        "head": context.head,
        "prefix": cell_prefix,
        "command": record.command,
        "start_utc": record.start,
        "end_utc": record.end,
        "duration_seconds": str(record.duration),
        "exit_code": str(record.exit_code),
        "log": str(record.log_path),
        "evidence_dir": str(record.live_dir),
        "isohome_dir": record.env.get("ISOHOME_DIR", ""),
    }
    if "BOT_LIVE_PARTNER_NAME_PREFIX" in cell.command:
        actual_partner_prefix = record.env.get("BOT_LIVE_PARTNER_NAME_PREFIX")
        if actual_partner_prefix is not None:
            receipt_fields["partner_prefix"] = actual_partner_prefix
    if context.catalog_root is not None:
        receipt_fields["catalog_root"] = context.catalog_root
    if record.unpack_record is not None:
        receipt_fields["unpack_source"] = record.unpack_record
    if record.upstream_output is not None:
        receipt_fields["verdict_sink"] = str(record.upstream_output / "verdict.json")
    return receipt_fields


def _run_one_pass(context: _CellRunContext, index: int, passed_pass: int) -> RunResult:
    cell = context.cells[index]
    cell_prefix = context.prefixes[index][0]
    pass_dir = context.evidence_root / cell.name / f"pass{passed_pass}"
    live_dir = pass_dir / "evidence"
    log_path = pass_dir / "cell.log"
    receipt_path = pass_dir / "receipt.txt"
    upstream_output: Path | None = None
    unpack_record: str | None = None
    upstream_results: tuple[UpstreamCaseResult, ...] = ()
    env: dict[str, str] = {}
    command = cell.command
    start = _utc_now()
    exit_code, end, duration = 1, _utc_now(), 0
    try:
        env, command, upstream_output, unpack_record, pass_dir, live_dir = (
            _prepare_pass(context, index, cell, passed_pass)
        )
        exit_code, start, end, duration = context.run_fn(
            cell=cell,
            repo=context.repo,
            env=env,
            command=command,
            log_path=log_path,
        )
    except Exception as error:  # Keep failures local to this pass.
        exit_code, end, duration = 1, _utc_now(), 0
        log_path.parent.mkdir(parents=True, exist_ok=True)
        with log_path.open("a", encoding="utf-8") as stream:
            stream.write(f"\nrunner error: {error}\n")
    if cell.name == live_map.UPSTREAM_RUNNER_CELL and context.upstream_ready:
        exit_code, upstream_results = _handle_upstream_verdict(
            context, exit_code, log_path, upstream_output
        )
    receipt_fields = _receipt_fields(
        context, cell, cell_prefix, passed_pass,
        _PassRecord(
            command=command, start=start, end=end, duration=duration,
            exit_code=exit_code, log_path=log_path, live_dir=live_dir,
            env=env, unpack_record=unpack_record, upstream_output=upstream_output,
        ),
    )
    write_receipt(receipt_path, receipt_fields)
    return RunResult(
        cell=cell.name,
        passed_pass=passed_pass,
        exit_code=exit_code,
        duration_seconds=duration,
        log_path=log_path,
        receipt_path=receipt_path,
        command=command,
        start_utc=start,
        end_utc=end,
        upstream_results=upstream_results,
    )


def _run_cell(context: _CellRunContext, index: int) -> list[RunResult]:
    cell = context.cells[index]
    cell_dir = context.evidence_root / cell.name
    cache_dir = cell_dir / "cache-289"
    client_dir = cell_dir / "client-unpack"
    cache_dir.mkdir(parents=True, exist_ok=True)
    client_dir.mkdir(parents=True, exist_ok=True)
    cell_passes = 1 if cell.name == live_map.UPSTREAM_RUNNER_CELL else context.passes
    return [
        _run_one_pass(context, index, passed_pass)
        for passed_pass in range(1, cell_passes + 1)
    ]


def _worker_failure_results(
    context: _CellRunContext, index: int, error: BaseException
) -> list[RunResult]:
    cell = context.cells[index]
    cell_passes = (
        1 if cell.name == live_map.UPSTREAM_RUNNER_CELL else context.passes
    )
    failed_results = []
    for passed_pass in range(1, cell_passes + 1):
        pass_dir = context.evidence_root / cell.name / f"pass{passed_pass}"
        log_path = pass_dir / "cell.log"
        receipt_path = pass_dir / "receipt.txt"
        start = _utc_now()
        end = _utc_now()
        try:
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text(
                f"worker error: {error}\n", encoding="utf-8"
            )
            write_receipt(
                receipt_path,
                {
                    "cell": cell.name,
                    "pass": str(passed_pass),
                    "repo": str(context.repo),
                    "head": context.head,
                    "prefix": context.prefixes[index][0],
                    "command": cell.command,
                    "start_utc": start,
                    "end_utc": end,
                    "duration_seconds": "0",
                    "exit_code": "1",
                    "log": str(log_path),
                    "evidence_dir": str(pass_dir / "evidence"),
                },
            )
        except Exception as artifact_error:
            print(
                "run-cells: cannot write worker failure artifacts "
                f"for {cell.name}: {artifact_error}",
                file=sys.stderr,
            )
        failed_results.append(
            RunResult(
                cell=cell.name,
                passed_pass=passed_pass,
                exit_code=1,
                duration_seconds=0,
                log_path=log_path,
                receipt_path=receipt_path,
                command=cell.command,
                start_utc=start,
                end_utc=end,
            )
        )
    return failed_results


def _submit_cells(
    context: _CellRunContext,
    gate: _CellExecutionGate,
    executor: concurrent.futures.ThreadPoolExecutor,
    order: list[int],
) -> dict[concurrent.futures.Future[list[RunResult]], int]:
    futures: dict[concurrent.futures.Future[list[RunResult]], int] = {}
    for index in order:
        future = executor.submit(
            gate.run,
            lambda index=index: _run_cell(context, index),
            exclusive=is_exclusive_cell(context.cells[index]),
        )
        futures[future] = index
    return futures


def _collect_results(
    context: _CellRunContext,
    futures: dict[concurrent.futures.Future[list[RunResult]], int],
    results_by_index: list[list[RunResult] | None],
) -> None:
    for future in concurrent.futures.as_completed(futures):
        index = futures[future]
        try:
            results_by_index[index] = future.result()
        except Exception as error:
            # A failed worker must not prevent the other futures from completing.
            results_by_index[index] = _worker_failure_results(context, index, error)


def _parallel_results(
    context: _CellRunContext, results_by_index: list[list[RunResult] | None]
) -> None:
    gate = _CellExecutionGate()
    order = sorted(
        range(len(context.cells)),
        key=lambda index: (_cell_priority(context.cells[index]), index),
    )
    executor = concurrent.futures.ThreadPoolExecutor(max_workers=context.jobs)
    try:
        futures = _submit_cells(context, gate, executor, order)
        _collect_results(context, futures, results_by_index)
    except BaseException:
        gate.cancel()
        executor.shutdown(wait=True, cancel_futures=True)
        raise
    else:
        executor.shutdown(wait=True)


def run_all(
    cells: list[live_map.Cell],
    options: RunOptions,
) -> list[RunResult]:
    _validate_run_options(cells, options)
    upstream_ready = _upstream_ready(options, cells)
    head = run_cells.repo_head(options.repo)
    run_fn = options.runner or run_one_cell_by_args
    prefixes = _cell_prefixes(cells, options.prefix, options.partner_prefix, options.jobs)
    context = _CellRunContext(
        cells=cells,
        prefixes=prefixes,
        evidence_root=options.evidence_root,
        passes=options.passes,
        repo=options.repo,
        engine_game_port=options.engine_game_port,
        engine_http_port=options.engine_http_port,
        quest_game_port=options.quest_game_port,
        quest_http_port=options.quest_http_port,
        defaults=options.defaults,
        catalog_root=options.catalog_root,
        unpack_source=options.unpack_source,
        upstream_manifest=options.upstream_manifest,
        upstream_cases=options.upstream_cases,
        upstream_archive=options.upstream_archive,
        upstream_ready=upstream_ready,
        head=head,
        run_fn=run_fn,
        precompile_failures={},
        jobs=options.jobs,
    )
    if options.jobs > 1 and options.runner is None:
        _precompile_phase(context, head)
    results_by_index: list[list[RunResult] | None] = [None] * len(cells)
    if options.jobs == 1:
        for index in range(len(cells)):
            results_by_index[index] = _run_cell(context, index)
    else:
        _parallel_results(context, results_by_index)
    return [
        result
        for cell_results in results_by_index
        if cell_results is not None
        for result in cell_results
    ]