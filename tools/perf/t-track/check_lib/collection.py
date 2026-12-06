"""Cargo test-run collection for the A10 gate."""

import json
import os
import subprocess

from .constants import CLASSES, ENTRIES, ROUNDS, SAMPLES
from .stats import measure_clock_quantum, summarize


class _CollectionState:
    """Mutable state accumulated across all rounds of one collection."""

    def __init__(self):
        self.runs = []
        self.identity = None
        self.allocations = {}
        self.batches = {}
        self.quantum_samples = []


def _measurement_environment(seed):
    environment = os.environ.copy()
    environment["BOT_NAV_BUILD"] = "skip"
    environment.pop("T_TRACK_SEED_SLOW_CLASS", None)
    if seed:
        environment["T_TRACK_SEED_SLOW_CLASS"] = "slot/mixed-dispatch"
    return environment


def _compile_crates(environment):
    crates = dict.fromkeys(crate for crate, _test in ENTRIES)
    for crate in crates:
        subprocess.run(
            ["cargo", "test", "--locked", "--release", "-p", crate,
             "--no-default-features", "--lib", "--no-run"],
            env=environment, check=True,
        )


def _run_entry(report, environment, crate, test):
    environment["T_TRACK_OUT"] = str(report)
    command = [
        "cargo", "test", "--locked", "--release", "-p", crate,
        "--no-default-features", "--lib", "--", "--ignored", "--exact", test,
        "--nocapture", "--test-threads=1",
    ]
    subprocess.run(command, env=environment, check=True)
    return json.loads(report.read_text())


def _check_methodology(current, report):
    if (current["schema"] != 2 or not current["release"]
            or current["samples"] != SAMPLES or current["warmup"] != 32
            or current["process_warmup_ms"] != 250):
        raise ValueError(f"unexpected measurement methodology: {report}")


def _absorb_class_row(row, state, classes):
    name = row["class"]
    if name in classes or len(row["samples_ns"]) != SAMPLES:
        raise ValueError(f"duplicate class or incomplete samples: {name}")
    batch = row["operations_per_sample"]
    if type(batch) is not int or batch < 1 or state.batches.setdefault(name, batch) != batch:
        raise ValueError(f"batch size changed: {name}")
    if row["zero_allocations_required"] and row["allocations_per_sample"] != 0:
        raise ValueError(f"steady path allocated: {name}")
    state.allocations.setdefault(name, []).append(row["allocations_per_sample"])
    classes[name] = summarize(row["samples_ns"])
    state.quantum_samples.append(row["samples_ns"])


def _absorb_report(data, report, state, classes):
    current = {key: data[key] for key in ("schema", "os", "arch", "release", "samples", "warmup", "process_warmup_ms")}
    _check_methodology(current, report)
    if state.identity is not None and state.identity != current:
        raise ValueError("measurement configuration changed between runs")
    state.identity = current
    for row in data["classes"]:
        _absorb_class_row(row, state, classes)


def _collect_round(output, round_index, environment, state):
    classes = {}
    for entry_index, (crate, test) in enumerate(ENTRIES):
        report = output / f"round-{round_index + 1}-{entry_index + 1}.json"
        data = _run_entry(report, environment, crate, test)
        _absorb_report(data, report, state, classes)
    if set(classes) != CLASSES:
        raise ValueError("benchmark load is incomplete")
    state.runs.append(classes)


def collect(output, seed):
    environment = _measurement_environment(seed)
    _compile_crates(environment)
    state = _CollectionState()
    for round_index in range(ROUNDS):
        _collect_round(output, round_index, environment, state)
    state.identity["operations_per_sample"] = state.batches
    return state.runs, state.identity, state.allocations, measure_clock_quantum(state.quantum_samples)