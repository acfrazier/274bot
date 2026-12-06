"""The latency lane: proxy lifecycle, stats, classification and the pass.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def band_name(rtt_ms: int) -> str:
    return f"rtt{rtt_ms}"


def latency_prefix(base: str, rtt_ms: int) -> str:
    """The account name prefix for one band.

    The mint accepts a prefix of 1 to 4 characters
    (`crates/host-play/src/play_bootstrap.rs`, `parse_live_name_prefix`),
    so the job prefix keeps only the characters the band digits leave:
    `nt` at rtt50 gives `nt50`; `nt` at rtt100 gives `n100`.
    """
    suffix = str(rtt_ms)
    keep = 4 - len(suffix)
    if not base or keep < 1:
        raise ValueError(f"cannot build a latency prefix from {base!r} and band {rtt_ms}")
    return base[:keep] + suffix


def classify_latency(zero: str | None, band: str, *, proxy_unavailable: bool = False) -> str:
    """The script-computed class of one band row against its zero row.

    `proxy_unavailable` wins over every other rule: the lane failed, not
    the product. A latency defect needs a zero PASS on the same night,
    commit, platform and frontend, and a band FAIL, TIMEOUT or ERROR.
    """
    if proxy_unavailable:
        return "proxy-unavailable"
    if zero is None or zero in ("UNAVAILABLE", "NOT_RUN", "SKIP"):
        return "no-baseline"
    if zero in ("FAIL", "TIMEOUT", "ERROR"):
        return "also-fails-at-0"
    return _band_class(band)


def _band_class(band: str) -> str:
    """The class of a band row once its zero row is a usable baseline."""
    if band == "PASS":
        return "pass"
    if band in ("FAIL", "TIMEOUT", "ERROR"):
        return "latency-defect"
    if band in ("NOT_RUN", "SKIP"):
        return "not-run"
    return "unavailable"  # band UNAVAILABLE for a non-proxy reason


def read_proxy_stats(path: Path) -> list[dict]:
    """Proxy stats records (JSON Lines). A torn last line is skipped."""
    if not path.is_file():
        return []
    records = []
    for line in run_nightly.rtext(path).splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            records.append(run_nightly.json.loads(line))
        except ValueError:
            continue
    return records


def _weighted_median(pairs: list[tuple[float, int]]) -> float | None:
    ordered = sorted(pairs)
    total = sum(weight for _value, weight in ordered)
    if total <= 0:
        return None
    upto = 0
    for value, weight in ordered:
        upto += weight
        if upto >= total / 2:
            return value
    return ordered[-1][0]


def aggregate_proxy_stats(records: list[dict], start_epoch: float | None = None,
                          end_epoch: float | None = None) -> dict:
    """Aggregate the records that opened inside one time window.

    Per-direction p50 and p95 are sample-weighted medians of the
    per-connection values of delayed records only. Direct (byte 15)
    records count toward connections and bytes, never toward queue
    delay. The login value is the median of the byte-14 records.
    """
    selected = [record for record in records
                if (start_epoch is None or record.get("opened_at_epoch", 0) >= start_epoch)
                and (end_epoch is None or record.get("opened_at_epoch", 0) <= end_epoch)]
    connections = {"game_14": 0, "ondemand_15": 0, "other": 0, "none": 0}
    for record in selected:
        first = record.get("first_byte")
        key = "game_14" if first == 14 else "ondemand_15" if first == 15 \
            else "none" if first is None else "other"
        connections[key] += 1

    def direction(field: str) -> dict:
        p50_pairs, p95_pairs, samples = [], [], 0
        for record in selected:
            if record.get("path") != "delayed":
                continue
            summary = record.get(field)
            if not summary:
                continue
            count = int(summary.get("samples", 0))
            samples += count
            p50_pairs.append((float(summary["p50"]), count))
            p95_pairs.append((float(summary["p95"]), count))
        p50, p95 = run_nightly._weighted_median(p50_pairs), run_nightly._weighted_median(p95_pairs)
        return {"p50_ms": round(p50, 3) if p50 is not None else None,
                "p95_ms": round(p95, 3) if p95 is not None else None,
                "samples": samples}

    logins = [record["login_first_response_ms"] for record in selected
              if record.get("first_byte") == 14 and record.get("login_first_response_ms") is not None]
    return {
        "records": len(selected),
        "connections": connections,
        "bytes_client_to_server": sum(record.get("bytes_client_to_server", 0) for record in selected),
        "bytes_server_to_client": sum(record.get("bytes_server_to_client", 0) for record in selected),
        "client_to_server": direction("queue_delay_ms_client_to_server"),
        "server_to_client": direction("queue_delay_ms_server_to_client"),
        "login_first_response_ms": round(run_nightly.statistics.median(logins), 3) if logins else None,
    }


def _cell_window(result: CellResult) -> tuple[float, float] | None:
    """The epoch window a started cell ran in.

    `started` carries whole seconds, so the parsed start sits at or
    before the true start. No start slack is needed. The end keeps one
    second for a connection that opens in the cell's last second.
    """
    if result.started is None or result.wall_s is None:
        return None
    try:
        start = run_nightly.dt.datetime.fromisoformat(result.started).timestamp()
    except ValueError:
        return None
    return start, start + result.wall_s + 1.0


def probe_latency_proxy(port: int, timeout: float = 5.0) -> tuple[bool, str]:
    """One probe connection through the proxy, before any cell starts.

    The probe sends the game first byte (14). The proxy then dials the
    engine, which takes as long as its own upstream dial allows (10 s):
    a refused loopback connect alone takes about 2 s on the Windows
    host. A dead engine makes the proxy close the probe once that dial
    fails. A live engine holds the connection while it waits for the
    rest of the login, or answers bytes. Both prove the path works.
    """
    try:
        with run_nightly.socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
            return _probe_socket(sock)
    except OSError as error:
        return False, f"probe connection failed: {error}"


def _probe_socket(sock) -> tuple[bool, str]:
    """Send the game first byte and judge how the proxy answers."""
    sock.sendall(bytes([14]))
    # Wait out the proxy's whole upstream dial. A short wait
    # mistakes a dead upstream for a live engine that holds the
    # connection: on Windows the refusal arrives after ~2 s,
    # past a 1 s wait, so the dead band looked healthy and its
    # cells started pointlessly before the health rule caught it.
    sock.settimeout(10.0)
    try:
        data = sock.recv(1)
    except run_nightly.socket.timeout:
        return True, "the engine holds the probe connection"
    if data == b"":
        return False, "the proxy closed the probe connection; the upstream is unreachable"
    return True, "the engine answered the probe connection"


def stop_latency_proxy(proc: subprocess.Popen) -> None:
    """Stop one recorded proxy process: stdin close, then the tree kill."""
    try:
        if proc.stdin is not None:
            proc.stdin.close()
    except (OSError, ValueError):
        pass
    try:
        proc.wait(timeout=5)
    except run_nightly.subprocess.TimeoutExpired:
        run_nightly.kill_tree(proc.pid, proc)
        _wait_quietly(proc)
    run_nightly.untrack(proc.pid)


def _wait_quietly(proc: subprocess.Popen) -> None:
    """Wait up to 5 s for `proc`; a second timeout ends the stop."""
    try:
        proc.wait(timeout=5)
    except run_nightly.subprocess.TimeoutExpired:
        pass


def _ready_port(ready: Path) -> int | None:
    """The listen port from the ready file, or None when absent or torn."""
    if not ready.is_file():
        return None
    try:
        return int(run_nightly.rtext(ready).strip())
    except ValueError:
        return None  # a torn ready read; poll again


def start_latency_proxy(band_dir: Path, one_way_ms: float
                        ) -> tuple[subprocess.Popen | None, int | None, str | None]:
    """Start one band proxy on a free loopback port.

    Return `(process, listen port, error)`. On an error the process is
    already stopped. Health rule part one: no ready file within 10 s, or
    an exited process, means the band never starts a cell.
    """
    band_dir.mkdir(parents=True, exist_ok=True)
    ready = band_dir / "proxy-ready.txt"
    if ready.exists():
        ready.unlink()
    cmd = [run_nightly.sys.executable, str(run_nightly.LATENCY_PROXY), "--listen", "127.0.0.1:0",
           "--upstream", f"{run_nightly.ENGINE_HOST}:{run_nightly.GAME_PORT}", "--delay-ms", str(one_way_ms),
           "--stats", str(band_dir / "proxy-stats.jsonl"), "--ready-file", str(ready)]
    with (band_dir / "proxy.log").open("wb") as proxy_log:
        proc = run_nightly.popen_group(cmd, stdin=run_nightly.subprocess.PIPE, stdout=proxy_log, stderr=proxy_log)
    run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
    deadline = run_nightly.time.monotonic() + 10.0
    while run_nightly.time.monotonic() < deadline:
        if proc.poll() is not None:
            run_nightly.untrack(proc.pid)
            return None, None, f"the proxy exited with code {proc.returncode}; see proxy.log"
        port = _ready_port(ready)
        if port is not None:
            return proc, port, None
        run_nightly.time.sleep(0.05)
    run_nightly.stop_latency_proxy(proc)
    return None, None, "the proxy ready file did not appear within 10 s"


def write_latency_json(cell_dir: Path, result: CellResult, *, rtt_ms: int, proxy_info: dict,
                       measured: dict, frontend_sha256: str | None, account_prefix: str) -> None:
    doc = {
        "cell": result.cell,
        "band": result.latency_band,
        "configured_rtt_ms": rtt_ms,
        "configured_one_way_ms": rtt_ms / 2,
        "result": result.result,
        "latency_class": result.latency_class,
        "ticks": result.ticks,
        "proxy": proxy_info,
        "measured": measured,
        "login_first_response_ms": measured.get("login_first_response_ms"),
        "connections": measured.get("connections"),
        "frontend_sha256": frontend_sha256,
        "account_prefix": account_prefix,
    }
    run_nightly.wtext(cell_dir / "latency.json", run_nightly.json.dumps(doc, indent=1) + "\n")


def count_latency_classes(rows: list[CellResult]) -> dict:
    counts = {name: 0 for name in run_nightly.LATENCY_CLASS_ORDER}
    for row in rows:
        counts[row.latency_class] = counts.get(row.latency_class, 0) + 1
    return counts


def latency_counts_text(counts: dict) -> str:
    return ", ".join(f"{name} {counts[name]}" for name in run_nightly.LATENCY_CLASS_ORDER if counts.get(name))


def run_latency_pass(branch: str, binary: Path | None, cells: list[str], bands: list[int],
                     run_dir: Path, *args, **kwargs) -> tuple[list[CellResult], dict]:
    """Run the latency cells once per band through one proxy per band.

    Return the band rows and the summary `latency` metadata. The pass
    fails closed: a proxy that does not start, does not answer the probe,
    dies during a band, or misses its measured delay band turns the
    affected rows UNAVAILABLE with class `proxy-unavailable`. It never
    turns a proxy failure into a product verdict.
    """
    deadline = run_nightly.step_deadline("latency", run_nightly.time.monotonic())
    proxy_sha = run_nightly.proxy_identity(run_nightly.LATENCY_PROXY) if run_nightly.LATENCY_PROXY.is_file() else None
    frontend_sha = run_nightly.sha256(binary) if binary is not None and binary.is_file() else None
    ctx = {"branch": branch, "binary": binary, "cells": cells, "run_dir": run_dir, "work": args[0],
           "base": args[1], "skips": args[2], "parallel": args[3], "zero": args[4],
           "unavailable": args[5], "build_ok": args[6], "deadline": deadline,
           "proxy_sha": proxy_sha, "frontend_sha": frontend_sha}
    block_unavailable, block_not_run, engine_detail, engine_started = _latency_preflight(ctx)
    rows_all: list[CellResult] = []
    band_meta: list[dict] = []
    try:
        for rtt_ms in bands:
            rows, entry = _run_band(ctx, rtt_ms, block_unavailable, block_not_run)
            rows_all += rows
            band_meta.append(entry)
    finally:
        if engine_started and run_nightly.ENGINE_MODE == "local":
            run_nightly.engine_stop(run_dir)
    meta = {"proxy": {"file": run_nightly.LATENCY_PROXY.name, "sha256": proxy_sha},
            "branch": run_nightly.LATENCY_BRANCH, "cells_file": run_nightly.LATENCY_CELLS_FILE,
            "report_only": True, "engine": engine_detail, "bands": band_meta}
    return rows_all, meta


def _latency_preflight(ctx: dict) -> tuple:
    """Gate the pass on quiet lock, build, console, and engine start.

    Return (block_unavailable, block_not_run, engine_detail, engine_started).
    """
    run_dir, binary = ctx["run_dir"], ctx["binary"]
    block_unavailable, block_not_run = ctx["unavailable"], None
    if run_nightly.note_quiet_lock():
        block_unavailable = f"MAC-QUIET: {run_nightly._quiet_lock_reason}"
    if not block_unavailable and (not ctx["build_ok"] or binary is None):
        block_not_run = "the build failed; see build.log"
    if not block_unavailable and not block_not_run and run_nightly.REQUIRE_CONSOLE:
        ok, detail, _facts = run_nightly.console_session()
        if not ok:
            block_unavailable = detail
    engine_detail, engine_started = None, False
    if not block_unavailable and not block_not_run:
        ok, detail = _engine_start_guarded(run_dir)
        engine_detail = detail
        if ok:
            engine_started = True
        elif run_nightly.note_quiet_lock():
            block_unavailable = f"MAC-QUIET: {run_nightly._quiet_lock_reason}"
        elif run_nightly.ENGINE_MODE == "remote":
            block_unavailable = run_nightly.remote_engine_failure(detail)
        else:
            block_not_run = f"engine {detail}"
    return block_unavailable, block_not_run, engine_detail, engine_started


def _engine_start_guarded(run_dir: Path) -> tuple:
    """engine_start tolerating the quiet-lock error; return (ok, detail)."""
    try:
        return run_nightly.engine_start(run_dir)
    except run_nightly.QuietLockError as error:
        return False, str(error)


def _run_band(ctx: dict, rtt_ms: int, block_unavailable, block_not_run) -> tuple:
    """Run one latency band through its proxy; return (rows, band_meta_entry)."""
    band = run_nightly.band_name(rtt_ms)
    one_way_ms = rtt_ms / 2
    prefix = run_nightly.latency_prefix(run_nightly.NAME_PREFIX, rtt_ms)
    root_name = f"cells-latency/{band}"
    bctx = {"band": band, "rtt_ms": rtt_ms, "one_way_ms": one_way_ms, "prefix": prefix, "root_name": root_name,
            "band_base": run_nightly.CellResult(**{**run_nightly.asdict(ctx["base"]),
                                                   "latency_band": band, "latency_rtt_ms": rtt_ms}),
            "band_dir": ctx["run_dir"] / "latency" / band,
            "proxy_info": {"file": run_nightly.LATENCY_PROXY.name, "sha256": ctx["proxy_sha"], "listen_port": None,
                           "upstream": f"{run_nightly.ENGINE_HOST}:{run_nightly.GAME_PORT}", "pid": None,
                           "stats": f"latency/{band}/proxy-stats.jsonl"}}
    rows, records, cells_started_epoch, proxy_failed_rows = _band_acquire(
        ctx, bctx, *_band_gate(ctx, block_unavailable, block_not_run))
    _band_rows_health(ctx, bctx, rows, records, cells_started_epoch, proxy_failed_rows)
    run_nightly.log(f"{ctx['branch']}: latency {band}: "
                    + run_nightly.latency_counts_text(run_nightly.count_latency_classes(rows)))
    entry = {"band": band, "rtt_ms": rtt_ms, "one_way_ms": one_way_ms, "account_prefix": prefix,
             "proxy": bctx["proxy_info"],
             "measured": run_nightly.aggregate_proxy_stats(records, cells_started_epoch)}
    return rows, entry


def _band_gate(ctx: dict, block_unavailable, block_not_run) -> tuple:
    """Re-check the quiet lock and deadline for one band; return (band_unavailable, band_not_run)."""
    if block_unavailable or block_not_run:
        return block_unavailable, block_not_run
    if run_nightly.note_quiet_lock():
        return f"MAC-QUIET: {run_nightly._quiet_lock_reason}", None
    if run_nightly.time.monotonic() >= ctx["deadline"]:
        return None, f"{run_nightly.deadline_text('latency')} reached before this band started"
    return None, None


def _band_acquire(ctx: dict, bctx: dict, band_unavailable, band_not_run) -> tuple:
    """Start the band proxy and run its cells; return (rows, records, cells_started_epoch, proxy_failed_rows)."""
    records: list[dict] = []
    cells_started_epoch = None
    proxy_failed_rows: set[str] = set()
    band, prefix, root_name = bctx["band"], bctx["prefix"], bctx["root_name"]
    if band_unavailable or band_not_run:
        rows, _runnable = run_nightly.cell_rows("tui", ctx["cells"], ctx["run_dir"], bctx["band_base"], ctx["skips"],
                                                band_unavailable, band_not_run, root_name=root_name)
        return rows, records, cells_started_epoch, proxy_failed_rows
    run_nightly.log(f"{ctx['branch']}: latency {band}: one-way {bctx['one_way_ms']:g} ms, prefix {prefix}")
    proc, port, error = run_nightly.start_latency_proxy(bctx["band_dir"], bctx["one_way_ms"])
    if error is not None:
        rows, _runnable = run_nightly.cell_rows("tui", ctx["cells"], ctx["run_dir"], bctx["band_base"], ctx["skips"],
                                                f"latency proxy unavailable: {error}", None, root_name=root_name)
        return rows, records, cells_started_epoch, {row.cell for row in rows}
    assert proc is not None and port is not None
    bctx["proxy_info"].update(listen_port=port, pid=proc.pid)
    probe_ok, probe_detail = run_nightly.probe_latency_proxy(port)
    if not probe_ok:
        run_nightly.stop_latency_proxy(proc)
        rows, _runnable = run_nightly.cell_rows("tui", ctx["cells"], ctx["run_dir"], bctx["band_base"], ctx["skips"],
                                                f"latency proxy unavailable: probe failed: {probe_detail}",
                                                None, root_name=root_name)
        return rows, records, cells_started_epoch, {row.cell for row in rows}
    assert ctx["binary"] is not None
    rows, runnable = run_nightly.cell_rows("tui", ctx["cells"], ctx["run_dir"], bctx["band_base"], ctx["skips"],
                                           None, None, root_name=root_name)
    # Records from this epoch on belong to cells. The health probe record,
    # opened before it, never counts toward a cell's measured delay.
    cells_started_epoch = run_nightly.time.time()
    if runnable:
        rows += run_nightly.run_cells("tui", ctx["binary"], runnable, ctx["run_dir"],
                                      ctx["work"] / "latency" / band, bctx["band_base"], ctx["parallel"],
                                      ctx["deadline"], ctx["branch"], label=f"tui {band}", game_port=port,
                                      name_prefix=prefix, root_name=root_name, step="latency")
    proxy_died = proc.poll() is not None
    run_nightly.stop_latency_proxy(proc)
    records = run_nightly.read_proxy_stats(bctx["band_dir"] / "proxy-stats.jsonl")
    if proxy_died:
        for row in rows:
            if row.result in ("FAIL", "TIMEOUT", "ERROR"):
                row.result = "UNAVAILABLE"
                row.reason = f"latency proxy died during the band (exit {proc.returncode})"
                proxy_failed_rows.add(row.cell)
    return rows, records, cells_started_epoch, proxy_failed_rows


def _band_rows_health(ctx: dict, bctx: dict, rows: list, records: list, cells_started_epoch,
                      proxy_failed_rows: set) -> None:
    """Sort rows, apply the proxy-health and zero-band rules, classify, and write each cell."""
    order = {cell: index for index, cell in enumerate(ctx["cells"])}
    rows.sort(key=lambda row: order.get(row.cell, len(order)))
    for row in rows:
        window = run_nightly._cell_window(row)
        if window is not None and cells_started_epoch is not None:
            window = (max(window[0], cells_started_epoch), window[1])
        measured = (run_nightly.aggregate_proxy_stats(records, window[0], window[1])
                    if window else run_nightly.aggregate_proxy_stats([]))
        _apply_band_health(row, measured, bctx["one_way_ms"], proxy_failed_rows)
        zero_row = ctx["zero"].get(row.cell)
        row.latency_class = run_nightly.classify_latency(
            zero_row.result if zero_row is not None else None, row.result,
            proxy_unavailable=row.cell in proxy_failed_rows)
        cell_dir = ctx["run_dir"] / bctx["root_name"] / row.cell
        cell_dir.mkdir(parents=True, exist_ok=True)
        run_nightly.write_cell(cell_dir, row)
        run_nightly.write_latency_json(cell_dir, row, rtt_ms=bctx["rtt_ms"], proxy_info=bctx["proxy_info"],
                                       measured=measured, frontend_sha256=ctx["frontend_sha"],
                                       account_prefix=bctx["prefix"])


def _apply_band_health(row, measured: dict, one_way_ms: float, proxy_failed_rows: set) -> None:
    """Turn a measured cell UNAVAILABLE when its delay misses the band or no delayed connection was seen."""
    if row.started is None or row.cell in proxy_failed_rows:
        return
    samples = (measured["client_to_server"]["samples"] + measured["server_to_client"]["samples"])
    p50s = [measured[direction]["p50_ms"] for direction in ("client_to_server", "server_to_client")
            if measured[direction]["p50_ms"] is not None]
    off_band = [p50 for p50 in p50s if abs(p50 - one_way_ms) > run_nightly.LATENCY_HEALTH_TOLERANCE_MS]
    if off_band:
        row.result = "UNAVAILABLE"
        row.reason = (f"latency proxy health: measured queue delay p50 {off_band} ms, "
                      f"configured one-way {one_way_ms:g} ms")
        proxy_failed_rows.add(row.cell)
    elif row.result == "PASS" and samples == 0:
        row.result = "UNAVAILABLE"
        row.reason = "latency proxy health: no delayed connection was recorded for this cell"
        proxy_failed_rows.add(row.cell)
