"""Command-line interface for the A10 benchmark gate."""

import argparse
import json
import os
import platform
import subprocess
from pathlib import Path

from .collection import collect
from .constants import CLASSES, DESCRIPTION, SCHEMA
from .gate import compare


def _build_parser():
    parser = argparse.ArgumentParser(description=DESCRIPTION)
    parser.add_argument("report", type=Path)
    parser.add_argument("baseline", type=Path, nargs="?")
    parser.add_argument("--record-baseline", action="store_true")
    parser.add_argument("--seed-slow-path", action="store_true")
    return parser


def _validate_args(parser, args):
    if not args.report.is_absolute():
        parser.error("report path must be absolute")
    if args.report.exists() or args.report.is_symlink():
        parser.error("report already exists")
    if os.environ.get("RUSTFLAGS") or os.environ.get("CARGO_ENCODED_RUSTFLAGS"):
        parser.error("timing builds must not set RUSTFLAGS")
    if args.record_baseline == (args.baseline is not None) or (args.record_baseline and args.seed_slow_path):
        parser.error("choose --record-baseline or an existing baseline, never seed a baseline")


def _load_baseline(parser, path):
    baseline = json.loads(path.read_text())
    if baseline["mode"] != "baseline" or baseline["schema"] != SCHEMA:
        parser.error("expected a recorded A10 baseline")
    if type(baseline.get("clock_quantum_ns")) is not int or baseline["clock_quantum_ns"] < 1:
        parser.error("baseline is missing a valid clock quantum")
    if baseline["host"] != platform.node():
        parser.error("baseline must come from this same worker")
    return baseline


def _validate_baseline(baseline, identity):
    if not baseline:
        return
    if baseline["measurement"] != identity:
        raise ValueError("baseline must use the same OS, architecture, profile and methodology")
    if any(set(run) != CLASSES for run in baseline["runs"]):
        raise ValueError("baseline load is incomplete")


def _report_fields(args, identity, runs, allocations, toolchain):
    return {
        "schema": SCHEMA, "mode": "baseline" if args.record_baseline else "gate",
        "measurement": identity, "host": platform.node(), "runs": runs,
        "allocations_per_sample": allocations,
        "seeded_slow_class": "slot/mixed-dispatch" if args.seed_slow_path else None,
        "baseline": str(args.baseline) if args.baseline else None,
        "source_revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "toolchain": toolchain,
        "rule": "per-class candidate p99 median of three runs <= max of three baseline p99 + max(baseline p99 spread, measured clock quantum); single-thread gating classes only; max and cross-thread service classes are diagnostic; no percentage allowance",
    }


def _write_report(path, result):
    with path.open("x") as destination:
        json.dump(result, destination, indent=2, allow_nan=False)
        destination.write("\n")


def main():
    parser = _build_parser()
    args = parser.parse_args()
    _validate_args(parser, args)
    baseline = _load_baseline(parser, args.baseline) if args.baseline else None
    toolchain = subprocess.check_output(["rustc", "-Vv"], text=True).strip()
    if baseline and baseline["toolchain"] != toolchain:
        raise ValueError("baseline must use the same Rust toolchain")
    output = args.report.with_suffix(".runs")
    output.mkdir(parents=True, exist_ok=False)
    runs, identity, allocations, clock_quantum_ns = collect(output, args.seed_slow_path)
    _validate_baseline(baseline, identity)
    gate_quantum_ns = baseline["clock_quantum_ns"] if baseline else clock_quantum_ns
    result = compare(baseline["runs"] if baseline else runs, runs, clock_quantum_ns=gate_quantum_ns)
    result.update(_report_fields(args, identity, runs, allocations, toolchain))
    _write_report(args.report, result)
    print(json.dumps(result, indent=2, allow_nan=False))
    return 0 if result["verdict"] == "pass" else 1