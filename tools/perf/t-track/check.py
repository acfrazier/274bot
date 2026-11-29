#!/usr/bin/env python3
"""A10: three-run measured upper edges, with no percentage allowance."""

import argparse
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys


ENTRIES = (
    ("script", "slot::t_track_bench::t_track_core_microbenchmark"),
    ("script", "work_admission::t_track_bench::t_track_admission_microbenchmark"),
    ("host-play", "t_track_bench::t_track_work_service_microbenchmark"),
)
CLASSES = {
    "seat/owned-batch", "seat/foreground-filter-release", "seat/admit-revoke-taken-batch",
    "slot/mixed-dispatch", "admission/grant-release", "admission/jobs-saturated",
    "admission/bytes-saturated", "admission/handles-saturated",
    "work-service/admit-complete-release", "work-service/saturated-refusal",
    "work-service/contended-capacity",
}
ROUNDS = 3
SAMPLES = 1000


def summarize(samples):
    if not samples or any(type(value) is not int or value < 0 for value in samples):
        raise ValueError("expected nonempty, uncensored nanosecond samples")
    ordered = sorted(samples)
    return {"p99_ns": ordered[math.ceil(len(ordered) * 0.99) - 1], "max_ns": ordered[-1]}


def compare(baseline, candidate):
    if len(baseline) != ROUNDS or len(candidate) != ROUNDS:
        raise ValueError("the gate requires exactly three runs per arm")
    names = set(baseline[0])
    if not names or any(set(run) != names for run in baseline + candidate):
        raise ValueError("benchmark classes differ or are missing")
    classes = {}
    failures = []
    for name in sorted(names):
        values = {}
        passed = True
        for metric in ("p99", "max"):
            old = [run[name][f"{metric}_ns"] for run in baseline]
            new = [run[name][f"{metric}_ns"] for run in candidate]
            if any(not math.isfinite(value) or value < 0 for value in old + new):
                raise ValueError(f"invalid {metric} samples for {name}")
            band = max(old)
            median = statistics.median(new)
            values[f"{metric}_baseline_runs_ns"] = old
            values[f"{metric}_candidate_runs_ns"] = new
            values[f"{metric}_band_ns"] = band
            values[f"{metric}_candidate_median_ns"] = median
            passed &= median <= band
        values["verdict"] = "pass" if passed else "fail"
        classes[name] = values
        if not passed:
            failures.append(name)
    return {"verdict": "fail" if failures else "pass", "gating_failures": failures, "classes": classes}


def collect(output, seed):
    environment = os.environ.copy()
    environment["BOT_NAV_BUILD"] = "skip"
    environment.pop("T_TRACK_SEED_SLOW_CLASS", None)
    if seed:
        environment["T_TRACK_SEED_SLOW_CLASS"] = "slot/mixed-dispatch"
    runs = []
    identity = None
    allocations = {}
    batches = {}
    for round_index in range(ROUNDS):
        classes = {}
        for entry_index, (crate, test) in enumerate(ENTRIES):
            report = output / f"round-{round_index + 1}-{entry_index + 1}.json"
            environment["T_TRACK_OUT"] = str(report)
            command = [
                "cargo", "test", "--locked", "--release", "-p", crate,
                "--no-default-features", "--lib", "--", "--ignored", "--exact", test,
                "--nocapture", "--test-threads=1",
            ]
            subprocess.run(command, env=environment, check=True)
            data = json.loads(report.read_text())
            current = {key: data[key] for key in ("schema", "os", "arch", "release", "samples", "warmup", "process_warmup_ms")}
            if current["schema"] != 2 or not current["release"] or current["samples"] != SAMPLES or current["warmup"] != 32 or current["process_warmup_ms"] != 250:
                raise ValueError(f"unexpected measurement methodology: {report}")
            if identity is not None and identity != current:
                raise ValueError("measurement configuration changed between runs")
            identity = current
            for row in data["classes"]:
                name = row["class"]
                if name in classes or len(row["samples_ns"]) != SAMPLES:
                    raise ValueError(f"duplicate class or incomplete samples: {name}")
                batch = row["operations_per_sample"]
                if type(batch) is not int or batch < 1 or batches.setdefault(name, batch) != batch:
                    raise ValueError(f"batch size changed: {name}")
                if row["zero_allocations_required"] and row["allocations_per_sample"] != 0:
                    raise ValueError(f"steady path allocated: {name}")
                allocations.setdefault(name, []).append(row["allocations_per_sample"])
                classes[name] = summarize(row["samples_ns"])
        if set(classes) != CLASSES:
            raise ValueError("benchmark load is incomplete")
        runs.append(classes)
    identity["operations_per_sample"] = batches
    return runs, identity, allocations


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("baseline", type=Path, nargs="?")
    parser.add_argument("--record-baseline", action="store_true")
    parser.add_argument("--seed-slow-path", action="store_true")
    args = parser.parse_args()
    if not args.report.is_absolute():
        parser.error("report path must be absolute")
    if args.report.exists() or args.report.is_symlink():
        parser.error("report already exists")
    if os.environ.get("RUSTFLAGS") or os.environ.get("CARGO_ENCODED_RUSTFLAGS"):
        parser.error("timing builds must not set RUSTFLAGS")
    if args.record_baseline == (args.baseline is not None) or (args.record_baseline and args.seed_slow_path):
        parser.error("choose --record-baseline or an existing baseline, never seed a baseline")
    baseline = None
    if args.baseline:
        baseline = json.loads(args.baseline.read_text())
        if baseline["mode"] != "baseline" or baseline["schema"] != 2:
            parser.error("expected a recorded A10 baseline")
        if baseline["host"] != platform.node():
            parser.error("baseline must come from this same worker")
    toolchain = subprocess.check_output(["rustc", "-Vv"], text=True).strip()
    if baseline and baseline["toolchain"] != toolchain:
        raise ValueError("baseline must use the same Rust toolchain")
    output = args.report.with_suffix(".runs")
    output.mkdir(parents=True, exist_ok=False)
    runs, identity, allocations = collect(output, args.seed_slow_path)
    if baseline and baseline["measurement"] != identity:
        raise ValueError("baseline must use the same OS, architecture, profile and methodology")
    if baseline and any(set(run) != CLASSES for run in baseline["runs"]):
        raise ValueError("baseline load is incomplete")
    result = compare(baseline["runs"] if baseline else runs, runs)
    result.update({
        "schema": 2, "mode": "baseline" if args.record_baseline else "gate",
        "measurement": identity, "host": platform.node(), "runs": runs,
        "allocations_per_sample": allocations,
        "seeded_slow_class": "slot/mixed-dispatch" if args.seed_slow_path else None,
        "baseline": str(args.baseline) if args.baseline else None,
        "source_revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "toolchain": toolchain,
        "rule": "per-class candidate median of three p99/max <= maximum of three baseline p99/max; no allowance",
    })
    with args.report.open("x") as destination:
        json.dump(result, destination, indent=2, allow_nan=False)
        destination.write("\n")
    print(json.dumps(result, indent=2, allow_nan=False))
    return 0 if result["verdict"] == "pass" else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        print(f"t-track benchmark: {error}", file=sys.stderr)
        sys.exit(1)
