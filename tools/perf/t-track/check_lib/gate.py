"""Three-run p99 gate comparison for the A10 benchmark."""

import math
import statistics

from .constants import DIAGNOSTIC_CLASSES, ROUNDS


def _valid_samples(name, values):
    if any(not math.isfinite(value) or value < 0 for value in values):
        raise ValueError(f"invalid samples for {name}")


def _class_verdict(gating, p99_passed):
    return "diagnostic" if not gating else ("pass" if p99_passed else "fail")


def _compare_class(name, baseline, candidate, clock_quantum_ns):
    old_p99 = [run[name]["p99_ns"] for run in baseline]
    new_p99 = [run[name]["p99_ns"] for run in candidate]
    old_max = [run[name]["max_ns"] for run in baseline]
    new_max = [run[name]["max_ns"] for run in candidate]
    _valid_samples(name, old_p99 + new_p99 + old_max + new_max)
    p99_spread_ns = max(old_p99) - min(old_p99)
    p99_allowance_ns = max(p99_spread_ns, clock_quantum_ns)
    p99_band_ns = max(old_p99) + p99_allowance_ns
    p99_median = statistics.median(new_p99)
    p99_passed = p99_median <= p99_band_ns
    max_band_ns = max(old_max)
    max_median = statistics.median(new_max)
    gating = name not in DIAGNOSTIC_CLASSES
    row = {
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
        "verdict": _class_verdict(gating, p99_passed),
    }
    failed = gating and not p99_passed
    return row, failed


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
        row, failed = _compare_class(name, baseline, candidate, clock_quantum_ns)
        classes[name] = row
        if failed:
            failures.append(name)
    return {
        "verdict": "fail" if failures else "pass",
        "gating_failures": failures,
        "clock_quantum_ns": clock_quantum_ns,
        "classes": classes,
    }