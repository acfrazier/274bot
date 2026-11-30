#!/usr/bin/env python3
"""A10: three-run p99 gate with a measured clock-quantum allowance; no percentage allowance."""

import argparse
import collections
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
DIAGNOSTIC_CLASSES = {"work-service/admit-complete-release", "work-service/contended-capacity"}
GATING_CLASSES = CLASSES - DIAGNOSTIC_CLASSES
if GATING_CLASSES | DIAGNOSTIC_CLASSES != CLASSES or GATING_CLASSES & DIAGNOSTIC_CLASSES:
    raise ValueError("class partition is inconsistent")
ROUNDS = 3
SAMPLES = 1000
SCHEMA = 3


def summarize(samples):
    if not samples or any(type(value) is not int or value < 0 for value in samples):
        raise ValueError("expected nonempty, uncensored nanosecond samples")
    ordered = sorted(samples)
    return {"p99_ns": ordered[math.ceil(len(ordered) * 0.99) - 1], "max_ns": ordered[-1]}


def measure_clock_quantum(sample_lists):
    if not isinstance(sample_lists, (list, tuple)) or not sample_lists:
        raise ValueError("expected nonempty raw sample lists")
    diffs = []
    for samples in sample_lists:
        if not isinstance(samples, (list, tuple)) or not samples:
            raise ValueError("expected nonempty raw sample lists")
        for value in samples:
            if type(value) is not int or value < 0:
                raise ValueError("expected nonnegative integer nanosecond samples")
        counts = collections.Counter(samples)
        dom = sorted(v for v, count in counts.items() if count >= max(1, len(samples) // 100))
        if len(dom) < 2:
            dom = sorted(counts)
        if len(dom) < 2:
            continue
        dom_set = set(dom)
        if any(v + 1 in dom_set and v + 2 in dom_set for v in dom):
            diffs.extend(later - earlier for earlier, later in zip(dom, dom[1:]))
            continue
        collapsed = []
        index = 0
        while index < len(dom):
            if index + 1 < len(dom) and dom[index + 1] - dom[index] == 1:
                winner = dom[index] if counts[dom[index]] > counts[dom[index + 1]] else dom[index + 1]
                collapsed.append(winner)
                index += 2
            else:
                collapsed.append(dom[index])
                index += 1
        diffs.extend(later - earlier for earlier, later in zip(collapsed, collapsed[1:]))
    if not diffs:
        return 1
    step_counts = collections.Counter(diffs)
    best_count = max(step_counts.values())
    mode_step = max(step for step, count in step_counts.items() if count == best_count)
    if step_counts.get(mode_step + 1, 0) * 4 >= best_count:
        return mode_step + 1
    return mode_step


def compare(baseline, candidate, clock_quantum_ns=1):
    if type(clock_quantum_ns) is not int or clock_quantum_ns < 1:
        raise ValueError("clock_quantum_ns must be a positive int")
    if len(baseline) != ROUNDS or len(candidate) != ROUNDS:
        raise ValueError("the gate requires exactly three runs per arm")
    names = set(baseline[0])
    if not names or any(set(run) != names for run in baseline + candidate):
        raise ValueError("benchmark classes differ or are missing")
    classes = {}
    failures = []
    for name in sorted(names):
        old_p99 = [run[name]["p99_ns"] for run in baseline]
        new_p99 = [run[name]["p99_ns"] for run in candidate]
        old_max = [run[name]["max_ns"] for run in baseline]
        new_max = [run[name]["max_ns"] for run in candidate]
        if any(not math.isfinite(value) or value < 0 for value in old_p99 + new_p99 + old_max + new_max):
            raise ValueError(f"invalid samples for {name}")
        p99_spread_ns = max(old_p99) - min(old_p99)
        p99_allowance_ns = max(p99_spread_ns, clock_quantum_ns)
        p99_band_ns = max(old_p99) + p99_allowance_ns
        p99_median = statistics.median(new_p99)
        p99_passed = p99_median <= p99_band_ns
        max_band_ns = max(old_max)
        max_median = statistics.median(new_max)
        gating = name not in DIAGNOSTIC_CLASSES
        classes[name] = {
            "p99_baseline_runs_ns": old_p99,
            "p99_candidate_runs_ns": new_p99,
            "p99_candidate_median_ns": p99_median,
            "p99_spread_ns": p99_spread_ns,
            "p99_allowance_ns": p99_allowance_ns,
            "p99_band_ns": p99_band_ns,
            "p99_within_band": p99_passed,
            "max_baseline_runs_ns": old_max,
            "max_candidate_runs_ns": new_max,
            "max_candidate_median_ns": max_median,
            "max_band_ns": max_band_ns,
            "max_within_band": max_median <= max_band_ns,
            "gating": gating,
            "verdict": "diagnostic" if not gating else ("pass" if p99_passed else "fail"),
        }
        if gating and not p99_passed:
            failures.append(name)
    return {
        "verdict": "fail" if failures else "pass",
        "gating_failures": failures,
        "clock_quantum_ns": clock_quantum_ns,
        "classes": classes,
    }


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
    quantum_samples = []
    for crate in dict.fromkeys(crate for crate, _test in ENTRIES):
        subprocess.run(
            ["cargo", "test", "--locked", "--release", "-p", crate,
             "--no-default-features", "--lib", "--no-run"],
            env=environment, check=True,
        )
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
                quantum_samples.append(row["samples_ns"])
        if set(classes) != CLASSES:
            raise ValueError("benchmark load is incomplete")
        runs.append(classes)
    identity["operations_per_sample"] = batches
    return runs, identity, allocations, measure_clock_quantum(quantum_samples)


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
        if baseline["mode"] != "baseline" or baseline["schema"] != SCHEMA:
            parser.error("expected a recorded A10 baseline")
        if type(baseline.get("clock_quantum_ns")) is not int or baseline["clock_quantum_ns"] < 1:
            parser.error("baseline is missing a valid clock quantum")
        if baseline["host"] != platform.node():
            parser.error("baseline must come from this same worker")
    toolchain = subprocess.check_output(["rustc", "-Vv"], text=True).strip()
    if baseline and baseline["toolchain"] != toolchain:
        raise ValueError("baseline must use the same Rust toolchain")
    output = args.report.with_suffix(".runs")
    output.mkdir(parents=True, exist_ok=False)
    runs, identity, allocations, clock_quantum_ns = collect(output, args.seed_slow_path)
    if baseline and baseline["measurement"] != identity:
        raise ValueError("baseline must use the same OS, architecture, profile and methodology")
    if baseline and any(set(run) != CLASSES for run in baseline["runs"]):
        raise ValueError("baseline load is incomplete")
    gate_quantum_ns = baseline["clock_quantum_ns"] if baseline else clock_quantum_ns
    result = compare(baseline["runs"] if baseline else runs, runs, clock_quantum_ns=gate_quantum_ns)
    result.update({
        "schema": SCHEMA, "mode": "baseline" if args.record_baseline else "gate",
        "measurement": identity, "host": platform.node(), "runs": runs,
        "allocations_per_sample": allocations,
        "seeded_slow_class": "slot/mixed-dispatch" if args.seed_slow_path else None,
        "baseline": str(args.baseline) if args.baseline else None,
        "source_revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "toolchain": toolchain,
        "rule": "per-class candidate p99 median of three runs <= max of three baseline p99 + max(baseline p99 spread, measured clock quantum); single-thread gating classes only; max and cross-thread service classes are diagnostic; no percentage allowance",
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
