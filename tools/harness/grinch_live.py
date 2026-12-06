#!/usr/bin/env python3
"""Run the real Grinch cells; own only the copied scratch engine process groups."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

from grinch_live_lib.core import CASES, cargo_case, content_identity, dump, source_identity
from grinch_live_lib.scratch import run_scratch
from grinch_live_lib.selftest import self_test


def _check_run_arguments(args: argparse.Namespace) -> None:
    for name in ("engine_dir", "catalog_root", "nav_pack", "evidence_dir", "worktree", "isohome"):
        path = getattr(args, name)
        if not path.is_absolute():
            raise ValueError(f"--{name.replace('_', '-')} must be absolute")


def _build_run_env(args: argparse.Namespace) -> dict[str, str]:
    if any(name in os.environ for name in ("QUESTER_TICK_MS", "CARGO_TARGET_DIR")):
        raise ValueError("unset QUESTER_TICK_MS and CARGO_TARGET_DIR before the Grinch runner")
    return os.environ.copy() | {"LIVE": "1", "BOT_CPU": "1", "BOT_DEBUG": "1",
        "BOT_LIVE_NAME_PREFIX": "gr25", "GRINCH_ENGINE_DIR": str(args.engine_dir),
        "GRINCH_CATALOG_ROOT": str(args.catalog_root), "GRINCH_NAV_PACK": str(args.nav_pack),
        "LIVE_EVIDENCE_DIR": str(args.evidence_dir), "NAV_PACK": str(args.nav_pack),
        "WORLD_NAV_PACK": str(args.nav_pack), "NAV_ARRIVAL_PACK": str(args.nav_pack),
        "BOT_NAV_BUILD": "skip", "ENGINE_DIR": str(args.engine_dir),
        "WORLD_ENGINE_DIR": str(args.engine_dir)}


def _record_cell_integrity(args: argparse.Namespace, cell: str, original_identity: str,
                           source_content: Path, engine_a: dict) -> None:
    observed_source = source_identity(args.engine_dir)
    observed_content = content_identity(source_content)
    unchanged = (observed_source == original_identity
                 and observed_content == engine_a["content_identity"])
    dump(args.evidence_dir / f"cell-{cell.lower()}-source-integrity.json", {
        "source_engine_before": original_identity, "source_engine_after": observed_source,
        "source_content_before": engine_a["content_identity"],
        "source_content_after": observed_content, "unchanged": unchanged})
    engine_a["content_unchanged"] = unchanged
    dump(args.evidence_dir / "engine-a-evidence.json", engine_a)
    if not unchanged:
        raise RuntimeError("Engine A source or content changed during the live cells")


def run(args: argparse.Namespace) -> None:
    _check_run_arguments(args)
    args.evidence_dir.parent.mkdir(parents=True, exist_ok=True)
    if shutil.disk_usage(args.evidence_dir.parent).free < 130 * 1024 ** 3:
        raise RuntimeError("scratch disk has less than Main's required 130 GiB free")
    args.evidence_dir.mkdir(parents=True, exist_ok=False)
    source_config = json.loads((args.engine_dir / "data/config/world.json").read_text())
    source_content = (args.engine_dir / source_config["build"]["srcDir"]).resolve()
    original_identity = source_identity(args.engine_dir)
    env = _build_run_env(args)
    a_manifest = args.evidence_dir / "engine-a-evidence.json"
    engine_a = {"kind": "engine_a", "engine_identity": original_identity,
        "content_identity": content_identity(source_content), "server_tick_ms": 600,
        "content_unchanged": True, "controlled_only_by_orchestrator": True}
    dump(a_manifest, engine_a)
    for cell in args.cells:
        try:
            for case in CASES[cell]:
                run_scratch(args, case, env, original_identity, source_content)
        finally:
            _record_cell_integrity(args, cell, original_identity, source_content, engine_a)
        cargo_case(args, f"grinch_{cell.lower()}_cell_oracle_live", 120, env,
                   args.evidence_dir / f"cell-{cell.lower()}-oracle.log")
    dump(args.evidence_dir / "runner-result.json", {"status": "PASS", "cells": args.cells,
        "engine_a_started_or_stopped": False, "scratch_process_trees_stopped": True})


def interrupted(signum: int, _frame: object) -> None:
    raise KeyboardInterrupt(f"received signal {signum}; stopping owned process groups")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--worktree", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--isohome", type=Path)
    parser.add_argument("--engine-dir", type=Path)
    parser.add_argument("--catalog-root", type=Path)
    parser.add_argument("--nav-pack", type=Path)
    parser.add_argument("--evidence-dir", type=Path)
    parser.add_argument("--request-id", default="GRINCH-1020")
    parser.add_argument("--cells", nargs="+", choices=tuple(CASES), default=["A", "B", "C"])
    args = parser.parse_args()
    if args.self_test:
        self_test(args.engine_dir)
        return
    for name in ("isohome", "engine_dir", "catalog_root", "nav_pack", "evidence_dir"):
        if getattr(args, name) is None:
            parser.error(f"--{name.replace('_', '-')} is required")
    signal.signal(signal.SIGTERM, interrupted)
    try:
        run(args)
    except (Exception, KeyboardInterrupt) as error:
        if args.evidence_dir.is_dir():
            dump(args.evidence_dir / "runner-result.json", {"status": "FAIL", "error": str(error)})
        print(f"FAIL: {error}", file=sys.stderr)
        raise SystemExit(1) from error


if __name__ == "__main__":
    main()