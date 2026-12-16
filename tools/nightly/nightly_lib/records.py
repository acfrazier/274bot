"""Cell and lane result records, receipts, verdicts and scheduling.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
# A frontend with an UNAVAILABLE outcome still prints its plain FAIL line.
# It also prints the outcome on its own line (`FAIL: UNAVAILABLE: ...`).
# The JSON record is the authority. This line is the fallback when the
# record does not parse, so the outcome stays UNAVAILABLE in each frontend.
UNAVAILABLE_LINE = run_nightly.re.compile(r"^FAIL: (UNAVAILABLE: .+)$", run_nightly.re.M)


@run_nightly.dataclass
class CellResult:
    cell: str
    result: str  # PASS, FAIL, TIMEOUT, ERROR, UNAVAILABLE, NOT_RUN, SKIP
    branch: str
    commit: str
    platform: str
    frontend: str = "tui"
    renderer: str | None = None  # "cpu" (BOT_CPU=1) or "gpu"
    ticks: int | None = None
    wall_s: float | None = None
    first_failure: str | None = None
    exit_code: int | None = None
    reason: str | None = None
    gate: str | None = None  # "--pair-core" when the cell ran under the pair witness
    started: str | None = None
    latency_band: str | None = None  # "rtt50" on latency-lane rows, else None
    latency_rtt_ms: int | None = None
    latency_class: str | None = None  # script-computed; see classify_latency
    receipt: dict | None = run_nightly.field(default=None, repr=False)


@run_nightly.dataclass
class LaneResult:
    lane: str
    result: str  # PASS, FAIL, TIMEOUT, UNAVAILABLE, NOT_RUN
    branch: str
    commit: str
    platform: str
    command: str = ""
    exit_code: int | None = None
    wall_s: float | None = None
    tests: dict | None = None  # summed `test result:` lines
    failed_tests: list[str] = run_nightly.field(default_factory=list)
    first_failure: str | None = None
    reason: str | None = None
    started: str | None = None


def receipt_names_cell(scenario: object, cell: str) -> bool:
    """Live cells name the receipt `scenario` with underscores; file scenarios
    use the scenario id, which has hyphens (`file_seams_r289` vs
    `file-seams-r289`). Both name the same cell."""
    return isinstance(scenario, str) and scenario.replace("-", "_") == cell.replace("-", "_")


def find_receipt(text: str, cell: str) -> dict | None:
    decoder = run_nightly.json.JSONDecoder()
    found = None
    for match in run_nightly.RECEIPT_START.finditer(text):
        try:
            value, _ = decoder.raw_decode(text, match.start())
        except run_nightly.json.JSONDecodeError:
            continue
        if receipt_names_cell(value.get("scenario"), cell) and value.get("outcome") in ("PASS", "FAIL", "UNAVAILABLE"):
            found = value
    return found


def record_receipt(result: CellResult, receipt: dict) -> None:
    result.receipt = receipt
    result.result = receipt["outcome"]
    result.ticks = receipt.get("ticks")
    if result.result == "FAIL":
        result.first_failure = (
            receipt.get("message") or receipt.get("failure") or receipt.get("predicate") or ""
        )[:400]
    elif result.result == "UNAVAILABLE":
        result.reason = (
            receipt.get("message") or receipt.get("failure") or receipt.get("predicate") or ""
        )[:400]


def verdict_line(text: str, cell: str) -> re.Match | None:
    """The plain PASS/FAIL verdict line for one cell.

    The panel prints the live name with its `script_` prefix. The TUI
    prints the bare cell name. Accept each form.
    """
    return run_nightly.re.search(
        rf"\b(PASS|FAIL): (?:live (?:script_)?|file scenario ){run_nightly.re.escape(cell)}\b",
        text,
    )


def apply_cell_outcome(result: CellResult, cell: str, frontend: str, combined: str, stderr_text: str,
                       *args, **kwargs) -> dict | None:
    """Set one finished cell's result from its output. Return its receipt.

    The parsed JSON record wins. Without it, a printed UNAVAILABLE line
    wins over the plain FAIL verdict line. The other fallbacks keep the
    runner's own states: TIMEOUT, NOT_RUN, the panel pair-gate
    UNAVAILABLE, and ERROR when no witness printed at all.
    """
    out_text, timed_out, cut_by_deadline, cap_s = args
    live_name = run_nightly.live_cell_name(cell)
    receipt = run_nightly.find_receipt(combined, live_name)
    if receipt is not None:
        run_nightly.record_receipt(result, receipt)
        return receipt
    unavailable = run_nightly.UNAVAILABLE_LINE.search(combined)
    verdict = run_nightly.verdict_line(combined, live_name)
    if unavailable is not None:
        result.result = "UNAVAILABLE"
        result.reason = unavailable.group(1).strip()[:400]
    elif verdict is not None:
        # The verdict line printed but its JSON record did not parse.
        result.result = verdict.group(1)
        result.reason = "verdict line without a parsable JSON record"
        if result.result == "FAIL":
            result.first_failure = run_nightly.first_failure_line(stderr_text) or verdict.group(0)
    elif timed_out:
        result.result = "TIMEOUT"
        bound = f"{frontend} step deadline reached" if cut_by_deadline else f"runner cap {cap_s}s reached"
        result.first_failure = (f"{bound} without a PASS/FAIL receipt; "
                                f"last: {run_nightly.first_failure_line(stderr_text) or '-'}")[:400]
    elif run_nightly._stop.is_set():
        result.result, result.reason = "NOT_RUN", "run interrupted while this cell ran"
    elif frontend == "panel" and run_nightly.PAIR_GATE_REFUSAL in stderr_text:
        result.result = "UNAVAILABLE"
        result.reason = ("paired proof: the panel step runs without the --pair-core gate; the tui step "
                         "runs it under --pair-core")
        result.first_failure = run_nightly.first_failure_line(stderr_text)
    else:
        result.result = "ERROR"
        result.first_failure = run_nightly.first_failure_line(stderr_text) or run_nightly.first_failure_line(out_text)
    return None


def first_failure_line(text: str) -> str | None:
    for line in text.splitlines():
        line = line.strip()
        if line and run_nightly.FAILURE_HINT.search(line):
            return line[:400]
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    return lines[-1][:400] if lines else None


def cell_row(result: CellResult) -> dict:
    """One cell row as JSON, without the receipt.

    The latency fields join only on latency rows. A zero-latency row keeps
    the exact keys it had before the lane existed, so a night with the lane
    off writes the same summary files as the runner without the lane.
    """
    row = run_nightly.asdict(result)
    row.pop("receipt")
    if result.receipt is not None and "catalog_card" in result.receipt:
        row["catalog_card"] = result.receipt["catalog_card"]
    if row["latency_band"] is None:
        for key in ("latency_band", "latency_rtt_ms", "latency_class"):
            row.pop(key)
    return row


def write_cell(cell_dir: Path, result: CellResult) -> CellResult:
    run_nightly.wtext(cell_dir / "result.json", run_nightly.json.dumps(run_nightly.cell_row(result), indent=1) + "\n")
    return result


def cell_rows(frontend: str, cells: list[str], run_dir: Path, base: CellResult, skips: dict[str, str],
              *args, **kwargs) -> tuple[list[CellResult], list[str]]:
    """Rows for cells that do not start (skip, unavailable, not run) and the runnable rest."""
    unavailable = args[0] if len(args) > 0 else None
    not_run = args[1] if len(args) > 1 else None
    root_name = kwargs.get("root_name")
    rows, runnable = [], []
    for cell in cells:
        fixed = {"cell": cell, "frontend": frontend, "renderer": "gpu" if run_nightly.GPU_CELLS.search(cell) else "cpu"}
        if cell in skips:
            row = run_nightly.CellResult(**{**run_nightly.asdict(base), **fixed, "result": "SKIP", "reason": skips[cell]})
        elif unavailable:
            row = run_nightly.CellResult(**{**run_nightly.asdict(base), **fixed, "result": "UNAVAILABLE", "reason": unavailable})
        elif not_run:
            row = run_nightly.CellResult(**{**run_nightly.asdict(base), **fixed, "result": "NOT_RUN", "reason": not_run})
        else:
            runnable.append(cell)
            continue
        cell_dir = (run_dir / root_name / cell) if root_name else run_nightly.cells_root(run_dir, frontend) / cell
        cell_dir.mkdir(parents=True, exist_ok=True)
        rows.append(run_nightly.write_cell(cell_dir, row))
    return rows, runnable


def cells_root(run_dir: Path, frontend: str) -> Path:
    return run_dir / ("cells" if frontend == "tui" else f"{frontend}-cells")


def read_catalog_start_witness(path: Path) -> dict | None:
    """Only one well-formed Start identity can qualify a cell."""
    try:
        with path.open("rb") as handle:
            data = handle.read(4097)
        if len(data) > 4096:
            return None
        witness = run_nightly.json.loads(data)
    except (OSError, UnicodeError, run_nightly.json.JSONDecodeError):
        return None
    if not isinstance(witness, dict) or set(witness) != {"name", "sha256"}:
        return None
    name, sha = witness["name"], witness["sha256"]
    if not isinstance(name, str) or not name or any(c in name for c in "\r\n\t"):
        return None
    return witness if isinstance(sha, str) and run_nightly.re.fullmatch(r"[0-9a-f]{64}", sha) else None


def schedule_cells(cells: list[str], frontend: str) -> list[str]:
    """Queue known long cells first without changing coverage or stable fallback order."""
    hints = run_nightly.CELL_RUNTIME_HINTS_S.get(frontend, {})
    return sorted(cells, key=lambda cell: -hints.get(cell, 0))


def count(rows) -> dict:
    counts = {key: 0 for key in run_nightly.ORDER}
    for row in rows:
        counts[row.result] = counts.get(row.result, 0) + 1
    return counts


def counts_text(counts: dict) -> str:
    return ", ".join(f"{key} {counts[key]}" for key in run_nightly.ORDER if counts.get(key))
