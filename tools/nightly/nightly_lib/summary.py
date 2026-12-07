"""summary.json and summary.md rendering.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def md_cell_table(results: list[CellResult]) -> list[str]:
    md = ["| Cell | Result | Ticks | Wall | First failure line / reason | Commit |",
          "|---|---|---:|---:|---|---|"]
    for result in sorted(results, key=lambda r: (run_nightly.ORDER.index(r.result), r.cell)):
        note = result.first_failure or result.reason or ""
        if result.gate:
            note = f"[{result.gate}] {note}".strip()
        if result.renderer == "gpu":
            note = f"[gpu] {note}".strip()
        note = note.replace("|", "\\|").replace("\n", " ")
        md.append(f"| `{result.cell}` | {result.result} | {result.ticks if result.ticks is not None else ''}"
                  f" | {run_nightly.fmt_s(result.wall_s) if result.wall_s is not None else ''} | {note} | `{result.commit}` |")
    return md


def md_latency_matrix(results: list[CellResult], latency_rows: list[CellResult]) -> list[str]:
    """The cell-by-band matrix for `summary.md`.

    One row per cell. `rtt0` is the main run of the same night. The class
    is the worst class across the bands, in `LATENCY_CLASS_ORDER`. Rows
    sort with `latency-defect` first, then `also-fails-at-0`, then the
    rest by cell name.
    """
    zero = {row.cell: row for row in results}
    bands = sorted({row.latency_rtt_ms for row in latency_rows if row.latency_rtt_ms is not None})
    by_cell: dict[str, dict[int, CellResult]] = {}
    for row in latency_rows:
        if row.latency_rtt_ms is not None:
            by_cell.setdefault(row.cell, {})[row.latency_rtt_ms] = row

    def worst_class(cell: str) -> str:
        classes = [row.latency_class or "" for row in by_cell[cell].values()]
        return min(classes, key=lambda name: run_nightly.LATENCY_CLASS_ORDER.index(name)
                   if name in run_nightly.LATENCY_CLASS_ORDER else len(run_nightly.LATENCY_CLASS_ORDER))

    def sort_key(cell: str) -> tuple[int, str]:
        rank = {"latency-defect": 0, "also-fails-at-0": 1}.get(worst_class(cell), 2)
        return rank, cell

    top = bands[-1] if bands else 0
    md = ["| Cell | rtt0 | " + " | ".join(f"rtt{band}" for band in bands)
          + f" | Class | Ticks 0→{top} |",
          "|---|---|" + "---|" * len(bands) + "---|---|"]
    for cell in sorted(by_cell, key=sort_key):
        zero_row = zero.get(cell)
        top_row = by_cell[cell].get(top)
        ticks = (f"{zero_row.ticks if zero_row is not None and zero_row.ticks is not None else '-'}"
                 f"→{top_row.ticks if top_row is not None and top_row.ticks is not None else '-'}")
        band_cells = " | ".join(by_cell[cell][band].result if band in by_cell[cell] else "-"
                                 for band in bands)
        md.append(f"| `{cell}` | {zero_row.result if zero_row is not None else '-'} | {band_cells} "
                  f"| {worst_class(cell)} | {ticks} |")
    return md


def write_summary(run_dir: Path, meta: dict, lanes: list[LaneResult], panel: list[CellResult],
                  results: list[CellResult], latency_rows: list[CellResult] | None = None) -> None:
    counts = run_nightly.count(results)
    summary = dict(meta, counts=counts, cells=[run_nightly.cell_row(row) for row in results])
    _summary_sections(summary, meta, lanes, panel, results, latency_rows)
    run_nightly.wtext(run_dir / "summary.json", run_nightly.json.dumps(summary, indent=1) + "\n")
    md = _summary_md_head(meta)
    _summary_md_body(meta, lanes, panel, results, latency_rows, summary=summary, counts=counts, md=md)
    run_nightly.wtext(run_dir / "summary.md", "\n".join(md) + "\n")


def _summary_sections(summary: dict, meta: dict, lanes: list[LaneResult], panel: list[CellResult],
                      results: list[CellResult], latency_rows) -> None:
    """Add lane/panel/latency count sections to the summary.json payload."""
    if "lanes" in meta["steps"]:
        summary["lane_counts"] = run_nightly.count(lanes)
        summary["lanes"] = [run_nightly.asdict(row) for row in lanes]
    if "panel" in meta["steps"]:
        summary["panel_counts"] = run_nightly.count(panel)
        summary["panel_cells"] = [run_nightly.cell_row(row) for row in panel]
    if latency_rows:
        # The main counts describe the zero run only. Band rows never
        # join them, so night-to-night readers keep their comparison.
        summary["latency_counts"] = run_nightly.count_latency_classes(latency_rows)
        summary["latency_cells"] = [run_nightly.cell_row(row) for row in latency_rows]


def _summary_md_head(meta: dict) -> list:
    """The header lines of summary.md."""
    md = [
        f"# Nightly {meta['run']}",
        "",
        f"- Job `{meta['job']}`",
        f"- Branch `{meta['branch']}` at `{meta['commit_full']}` (revision {meta['revision']}"
        + (f", cells from `{meta['cells_file']}`" if meta.get("cells_file") else "") + ")",
        f"- Platform {meta['platform']} ({meta['os']}, host {meta['host']})",
        f"- Started {meta['started']}, finished {meta['finished']}, wall {run_nightly.fmt_s(meta['wall_s'])}",
        f"- Build: {'FAILED' if not meta['build']['ok'] else 'ok' if meta['build'].get('ran', True) else 'not run'}"
        f" ({run_nightly.fmt_s(meta['build']['wall_s'])})"
        + (f": {meta['build']['error']}" if meta['build'].get('error') else ""),
        f"- Engine: {meta['engine']['status']}; catalog `{meta['catalog_commit']}`; "
        f"{meta['parallel']} cells in parallel; outer cap {meta['cell_cap_s']} s",
        f"- Engine commits: {run_nightly.engine_commits_text(meta['engine'].get('commits'))}",
    ]
    if meta.get("status"):
        md.append(f"- Status: {meta['status']}")
    if meta.get("unchanged_from"):
        md.append(f"- Earlier complete run: `{meta['unchanged_from']}`")
    md.append(f"- Branch list: {run_nightly.branch_list_text(meta.get('branch_list') or {})}")
    md.append(f"- Runner self-update: {run_nightly.self_update_text(meta.get('self_update') or {})}")
    md.append("- " + run_nightly.api_drift_md_line(
        meta.get("rs2b0t_api") or {"status": "unavailable", "reason": "not checked"}))
    if meta.get("quiet_lock"):
        md.append(f"- Quiet lock stopped further work: `{meta['quiet_lock']}`")
    if meta.get("session"):
        md.append(f"- Session: {meta['session']['status']}")
    return md


def _summary_md_body(meta: dict, lanes: list[LaneResult], panel: list[CellResult], results: list[CellResult],
                     latency_rows, *, summary: dict, counts: dict, md: list) -> None:
    """Append the step, lane, panel, tui and latency sections to the summary.md lines."""
    for name, step in meta["steps"].items():
        if name == "tui" and len(meta["steps"]) == 1:
            continue
        md.append(f"- Step `{name}`: {step['status']}, deadline {step['deadline_s']} s"
                  + (f", wall {run_nightly.fmt_s(step.get('wall_s'))}" if step.get("wall_s") is not None else ""))
    if "lanes" in meta["steps"]:
        md.append("- Lane counts: " + run_nightly.counts_text(summary["lane_counts"]))
    if "panel" in meta["steps"]:
        md.append("- Panel cell counts: " + run_nightly.counts_text(summary["panel_counts"]))
    md += [("- Counts: " if len(meta["steps"]) == 1 else "- TUI cell counts: ") + run_nightly.counts_text(counts)]
    if latency_rows:
        md.append("- Latency counts: " + run_nightly.latency_counts_text(summary["latency_counts"]))
    md.append("")
    if meta.get("interrupted"):
        md += ["**Run interrupted** before every cell finished.", ""]
    if "lanes" in meta["steps"]:
        _summary_md_lanes(lanes, md)
    if "panel" in meta["steps"]:
        md += ["## panel-play cells", ""] + run_nightly.md_cell_table(panel) + [""]
    if len(meta["steps"]) > 1:
        md += ["## tui-play cells", ""]
    md += run_nightly.md_cell_table(results)
    if latency_rows:
        proxy_sha = (meta.get("latency") or {}).get("proxy", {}).get("sha256")
        md += ["", "## Latency lane (tui, dev only, report-only)", "",
               f"Proxy `latency_proxy.py` sha256 `{proxy_sha}`. Bands are RTT in ms. "
               "Zero (`rtt0`) is the main run above. The class is the worst band class. "
               "Per-cell detail sits in `cells-latency/<band>/<cell>/latency.json`.", ""]
        md += run_nightly.md_latency_matrix(results, latency_rows)


def _summary_md_lanes(lanes: list[LaneResult], md: list) -> None:
    """The CI lanes table section of summary.md."""
    md += ["## CI lanes", "", "| Lane | Result | Tests (pass/fail/ignored) | Wall | First failure / reason |",
           "|---|---|---|---:|---|"]
    for lane in lanes:
        tests = (f"{lane.tests['passed']}/{lane.tests['failed']}/{lane.tests['ignored']}"
                 if lane.tests else "")
        note = (lane.first_failure or lane.reason or "").replace("|", "\\|").replace("\n", " ")
        md.append(f"| `{lane.lane}` | {lane.result} | {tests} | "
                  f"{run_nightly.fmt_s(lane.wall_s) if lane.wall_s is not None else ''} | {note} |")
    md.append("")


def write_unchanged_summary(run_dir: Path, expected: dict, ctx: dict) -> Path:
    previous = ctx["previous"]
    finished = run_nightly.now_iso()
    meta = dict(
        expected,
        status="SKIPPED-UNCHANGED",
        unchanged_from=previous.name,
        skipped_cells=list(ctx["selected_cells"]),
        run=run_dir.name,
        started=ctx["started"],
        finished=finished,
        wall_s=round(run_nightly.time.monotonic() - ctx["started_wall"], 1),
        interrupted=False,
        quiet_lock=None,
        session=ctx["session"],
        unavailable=None,
        steps={name: {"status": f"skipped: unchanged from {previous.name}",
                      "deadline_s": deadline_s}
               for name, deadline_s in ctx["step_deadlines"].items()},
        build=dict(ok=True, ran=False, wall_s=0.0, error=None,
                   tui_play_sha256=None, panel_play_sha256=None),
        engine=run_nightly.engine_summary(ctx["engine_status"], ctx["local_identity"]),
        tree=str(ctx["tree"]) if ctx["tree"] else None,
        rs2b0t_api={"status": "unavailable", "reason": "not checked for unchanged run"},
    )
    run_nightly.write_summary(run_dir, meta, [], [], [])
    run_nightly.write_source_manifest(run_dir)
    run_nightly.wtext(run_dir / "DONE", finished + "\n")
    run_nightly.log(f"{expected['branch']}: SKIPPED-UNCHANGED; using complete run {previous.name}")
    return run_dir


def fail_broken_contract(st: dict, error: RuntimeError) -> "run_nightly.Path":
    """A broken tree contract fails this branch only: fill the state the skipped
    phases would have set, run nothing, and write the complete FAIL summary."""
    st["tree_contract"] = "broken"
    st["build_ok"], st["build_error"] = False, str(error)
    st["skips"], st["cells"] = {}, []
    st["band_wanted"] = run_nightly.LATENCY_BANDS if st["latency_bands"] is None else st["latency_bands"]
    st["latency_enabled"] = False
    st["latency_names"], st["latency_active"] = [], False
    st["cell_steps"] = [name for name in run_nightly.STEPS if name in ("panel", "tui")]
    st["step_deadlines"] = {name: run_nightly.STEP_DEADLINE_S[name] for name in run_nightly.STEPS}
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
    st["catalog_before"] = None
    st["local_identity"] = None
    st["lane_names"] = None
    st["cell_base"] = run_nightly.CellResult(cell="", result="NOT_RUN", branch=st["branch"],
                                             commit=st["commit"], platform=st["ident"]["platform"])
    st["lane_base"] = run_nightly.LaneResult(lane="", result="NOT_RUN", branch=st["branch"],
                                             commit=st["commit"], platform=st["ident"]["platform"])
    st["work"] = run_nightly.ROOT / "work" / st["run_dir"].name
    st["lanes"], st["panel"], st["results"] = [], [], []
    st["engine_status"] = "not started"
    st["build_ran"], st["build_wall"] = False, 0.0
    st["latency_rows"], st["latency_meta"] = [], None
    return run_nightly._write_summary(st)
