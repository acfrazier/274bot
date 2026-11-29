#!/usr/bin/env python3
"""Validate versioned performance receipts without running a product."""

from __future__ import annotations

import argparse
import copy
import json
import math
import re
import statistics
import sys
from pathlib import Path
from typing import Any

REPEAT_SCHEMA = "274bot-perf-repeat-v1"
SERIES_SCHEMA = "274bot-perf-series-v1"
RESULT_SCHEMA = "274bot-perf-result-v1"
READINESS_SCHEMA = "274bot-perf-readiness-v1"
W_OBSERVATION_SCHEMA = "274bot-w-observation-v1"
F_OBSERVATION_SCHEMA = "274bot-f-observation-v1"
NS = 1_000_000_000
HEADED_REFERENCES = {"REF-GPU-4C8G": (4, 8 * 1024**3),
                     "REF-MAC-VM-2C8G": (2, 8 * 1024**3),
                     "REF-MAC": (10, 16 * 1024**3)}
HEADED_BUDGETS = {"B-FRAME", "B-CPU-HEADED"}
MIB = 1024 * 1024
GIB = 1024 * MIB

BUDGETS: dict[str, dict[str, Any]] = {
    "B-MEM-IDLE": {"population": 10, "kind": "rss", "limit_per_bot": 32 * MIB},
    "B-MEM-WORK": {"population": 10, "kind": "rss", "limit_per_bot": 64 * MIB},
    "B-START-WARM": {"population": 1, "kind": "startup", "limit_seconds": 5.0},
    "B-START-COLD": {"population": 1, "kind": "startup", "limit_seconds": 10.0},
    "B-CPU-WORK": {"population": 10, "kind": "cpu", "limit_ms_per_bot": 100.0},
    "B-FRAME": {"population": 10, "kind": "frame", "limit_ms": 8},
    "B-CPU-HEADED": {"population": 10, "kind": "headed_cpu"},
}
WORKING_BUDGETS = {"B-MEM-WORK", "B-CPU-WORK", "B-CPU-HEADED"}
IDLE_BUDGETS = {"B-MEM-IDLE"}
STARTUP_BUDGETS = {"B-START-WARM", "B-START-COLD"}
REFERENCE_ID = "REF-LX-2C4G"
REFERENCE_CPUS = 2
REFERENCE_PHYSICAL_BYTES = 4 * GIB
PRODUCT_MEMORY_BYTES = 3 * GIB
ALLOWED_GUARDS = {"guard1", "guard2", "ardougne_guard"}
ATTEMPT_MESSAGE = "You attempt to pick the guard's pocket."
ATTEMPT_SOURCE = "CONTENT/scripts/skill_thieving/scripts/thieving.rs2:4"
CONSUMPTION_SOURCE = (
    "CONTENT/scripts/player/scripts/consumption/effects/scripts/consume_effects.rs2:147-169"
)
RANGE_PREDICATE = "Player.inOperableDistance"


class InvalidEvidence(ValueError):
    """The supplied receipt cannot establish a comparable measurement."""

class InvalidRefresh(InvalidEvidence):
    """Presentation and mode-query evidence cannot establish the refresh band."""


def _mapping(value: Any, label: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise InvalidEvidence(f"{label} must be an object")
    return value


def _fields(value: dict[str, Any], required: set[str], label: str) -> None:
    missing = sorted(required - value.keys())
    if missing:
        raise InvalidEvidence(f"{label} missing named fields: {', '.join(missing)}")


def _string(value: Any, label: str, *, nonempty: bool = True) -> str:
    if not isinstance(value, str) or (nonempty and not value):
        raise InvalidEvidence(f"{label} must be a non-empty string")
    return value


def _integer(value: Any, label: str, *, minimum: int = 0) -> int:
    if type(value) is not int or value < minimum:
        raise InvalidEvidence(f"{label} must be an integer >= {minimum}")
    return value


def _number(value: Any, label: str, *, minimum: float = 0.0) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise InvalidEvidence(f"{label} must be a finite number >= {minimum}")
    result = float(value)
    if not math.isfinite(result) or result < minimum:
        raise InvalidEvidence(f"{label} must be a finite number >= {minimum}")
    return result


def _boolean(value: Any, label: str) -> bool:
    if type(value) is not bool:
        raise InvalidEvidence(f"{label} must be a boolean")
    return value


def _int_list(value: Any, label: str, *, nonempty: bool = True) -> list[int]:
    if not isinstance(value, list) or (nonempty and not value):
        raise InvalidEvidence(f"{label} must be a {'non-empty ' if nonempty else ''}integer array")
    result = [_integer(item, f"{label}[{index}]") for index, item in enumerate(value)]
    if len(set(result)) != len(result):
        raise InvalidEvidence(f"{label} contains duplicate values")
    return result


def _release_tuple(release: Any) -> tuple[int, ...]:
    text = _string(release, "release")
    try:
        parts = tuple(int(part) for part in text.split("."))
    except ValueError as exc:
        raise InvalidEvidence(f"release must be numeric dotted version: {text}") from exc
    if not parts or any(part < 0 for part in parts):
        raise InvalidEvidence(f"invalid release: {text}")
    return parts


def _require_repeat_shape(repeat: Any, label: str) -> dict[str, Any]:
    row = _mapping(repeat, label)
    _fields(
        row,
        {
            "schema",
            "release",
            "repeat_index",
            "started_monotonic_ns",
            "finished_monotonic_ns",
            "budget_id",
            "n",
            "identity",
            "effective_limits",
            "storage",
            "cost",
        },
        label,
    )
    if row["schema"] != REPEAT_SCHEMA:
        raise InvalidEvidence(f"{label}.schema must be {REPEAT_SCHEMA}")
    _release_tuple(row["release"])
    _integer(row["repeat_index"], f"{label}.repeat_index", minimum=1)
    start = _integer(row["started_monotonic_ns"], f"{label}.started_monotonic_ns")
    end = _integer(row["finished_monotonic_ns"], f"{label}.finished_monotonic_ns")
    if end <= start:
        raise InvalidEvidence(f"{label} has an empty or reversed monotonic interval")
    budget_id = _string(row["budget_id"], f"{label}.budget_id")
    if budget_id not in BUDGETS:
        raise InvalidEvidence(f"unknown budget id: {budget_id}")
    _integer(row["n"], f"{label}.n", minimum=1)
    return row


def _identity_projection(repeat: dict[str, Any]) -> tuple[Any, ...]:
    identity = _mapping(repeat["identity"], "identity")
    product = _mapping(identity.get("product"), "identity.product")
    engine = _mapping(identity.get("engine"), "identity.engine")
    build = _mapping(identity.get("build"), "identity.build")
    _fields(build, {"product_revision", "client_revision", "content_revision", "pack_revision",
                    "generated_facts_decision", "executable_hashes", "profile", "rustflags"}, "identity.build")
    for field in ("product_revision", "client_revision", "content_revision", "pack_revision",
                  "generated_facts_decision"):
        _string(build[field], f"identity.build.{field}")
    hashes = _mapping(build["executable_hashes"], "identity.build.executable_hashes")
    _fields(hashes, {"product", "engine"}, "identity.build.executable_hashes")
    for name, digest in hashes.items():
        if not isinstance(digest, str) or re.fullmatch(r"[0-9a-f]{64}", digest) is None:
            raise InvalidEvidence(f"identity.build.executable_hashes.{name} must be a SHA-256 digest")
    if build["profile"] != "release" or build["rustflags"] != "":
        raise InvalidEvidence("measurements require a release profile without RUSTFLAGS")
    return (
        identity.get("reference_id"),
        identity.get("reference_kind"),
        identity.get("storage_identity"),
        product.get("physical_host_id"),
        engine.get("physical_host_id"),
        engine.get("revision"),
        engine.get("network_path"),
        json.dumps(build, sort_keys=True),
        json.dumps(identity.get("headed"), sort_keys=True),
        json.dumps([
            {**{key: lane.get(key) for key in ("lane", "manifest", "selected_account", "clock_id")},
             "accounts": [bot.get("account") for bot in _array(lane.get("bots", []), "F.bots")
                          if isinstance(bot, dict)]}
            for lane in _array(repeat.get("frame_lanes", []), "frame_lanes") if isinstance(lane, dict)
        ], sort_keys=True),
    )


def aggregate_repeats(repeats: list[dict[str, Any]]) -> dict[str, Any]:
    """Build one series only from exactly three non-overlapping ordered runs."""
    if not isinstance(repeats, list) or len(repeats) != 3:
        raise InvalidEvidence("a series requires exactly three sequential repeats")
    rows = [_require_repeat_shape(repeat, f"repeats[{index}]") for index, repeat in enumerate(repeats)]
    if [row["repeat_index"] for row in rows] != [1, 2, 3]:
        raise InvalidEvidence("repeat_index values must be ordered exactly 1, 2, 3")
    first = rows[0]
    projection = _identity_projection(first)
    previous_end = 0
    for index, row in enumerate(rows):
        if row["release"] != first["release"]:
            raise InvalidEvidence("repeats have different release identities")
        if row["budget_id"] != first["budget_id"] or row["n"] != first["n"]:
            raise InvalidEvidence("repeats have different budget or population identities")
        if _identity_projection(row) != projection:
            raise InvalidEvidence("repeats have different reference, host, engine, or storage identities")
        start = row["started_monotonic_ns"]
        if index and start < previous_end:
            raise InvalidEvidence("repeat intervals overlap or are out of sequential order")
        previous_end = row["finished_monotonic_ns"]
    return {
        "schema": SERIES_SCHEMA,
        "release": first["release"],
        "budget_id": first["budget_id"],
        "n": first["n"],
        "repeats": copy.deepcopy(rows),
    }


def _validate_identity(repeat: dict[str, Any], n: int) -> None:
    identity = _mapping(repeat["identity"], "identity")
    _fields(
        identity,
        {"reference_id", "reference_kind", "storage_identity", "product", "engine"},
        "identity",
    )
    reference = _string(identity["reference_id"], "identity.reference_id")
    storage_identity = _string(identity["storage_identity"], "identity.storage_identity")
    allowed = HEADED_REFERENCES if repeat["budget_id"] in HEADED_BUDGETS else {REFERENCE_ID: None}
    if reference not in allowed:
        raise InvalidEvidence(f"unsupported reference {reference} for {repeat['budget_id']}")
    if repeat["budget_id"] == "B-CPU-HEADED" and reference == "REF-MAC":
        raise InvalidEvidence("native Mac headed CPU is diagnostic, not B-CPU-HEADED")
    if repeat["budget_id"] in HEADED_BUDGETS:
        headed = _mapping(identity.get("headed"), "identity.headed")
        _fields(headed, {"os_build", "gpu", "driver", "backend", "display_id", "hypervisor"},
                "identity.headed")
        for field in ("os_build", "gpu", "driver", "backend", "display_id", "hypervisor"):
            _string(headed[field], f"identity.headed.{field}")
    if identity["reference_kind"] != "REFERENCE":
        raise InvalidEvidence("experiment identities cannot qualify as reference measurements")
    if storage_identity == "LX-CG38-v1":
        raise InvalidEvidence("LX-CG38-v1 is experiment-only and is not an adopted reference identity")

    product = _mapping(identity["product"], "identity.product")
    _fields(product, {"host_id", "physical_host_id", "pid", "cgroup"}, "identity.product")
    product_host = _string(product["host_id"], "identity.product.host_id")
    product_machine = _string(product["physical_host_id"], "identity.product.physical_host_id")
    product_cgroup = _string(product["cgroup"], "identity.product.cgroup")
    _integer(product["pid"], "identity.product.pid", minimum=1)

    engine = _mapping(identity["engine"], "identity.engine")
    _fields(
        engine,
        {
            "host_id",
            "physical_host_id",
            "pid",
            "cgroup",
            "cpuset_cpus",
            "cpu_max",
            "memory_max_bytes",
            "memory_swap_max_bytes",
            "network_path",
            "revision",
            "active_accounts",
            "account_census",
            "observed_cpu_seconds",
            "peak_memory_bytes",
        },
        "identity.engine",
    )
    if _string(engine["host_id"], "identity.engine.host_id") == product_host:
        raise InvalidEvidence("engine and product share a host")
    if _string(engine["physical_host_id"], "identity.engine.physical_host_id") == product_machine:
        raise InvalidEvidence("engine and product share a physical host")
    if _string(engine["cgroup"], "identity.engine.cgroup") == product_cgroup:
        raise InvalidEvidence("engine and product share a cgroup")
    _integer(engine["pid"], "identity.engine.pid", minimum=1)
    if len(_int_list(engine["cpuset_cpus"], "identity.engine.cpuset_cpus")) != 2:
        raise InvalidEvidence("engine reservation must expose exactly two CPUs")
    engine_quota = _cpu_max(engine["cpu_max"], "identity.engine.cpu_max")
    if engine_quota is None or engine_quota[0] != 2 * engine_quota[1]:
        raise InvalidEvidence("engine reservation must have a two-CPU quota")
    if _integer(engine["memory_max_bytes"], "identity.engine.memory_max_bytes") != 4 * GIB:
        raise InvalidEvidence("engine reservation must have 4 GiB of memory")
    if _integer(engine["memory_swap_max_bytes"], "identity.engine.memory_swap_max_bytes") != 0:
        raise InvalidEvidence("engine reservation must have no swap")
    _number(engine["observed_cpu_seconds"], "identity.engine.observed_cpu_seconds")
    _integer(engine["peak_memory_bytes"], "identity.engine.peak_memory_bytes")
    if engine["network_path"] != "direct_lan":
        raise InvalidEvidence("engine network path is not the required direct LAN")
    _string(engine["revision"], "identity.engine.revision")
    if _integer(engine["active_accounts"], "identity.engine.active_accounts") != n:
        raise InvalidEvidence("engine account census does not match the measured population")
    census = _mapping(engine["account_census"], "identity.engine.account_census")
    _fields(census, {"complete", "samples"}, "identity.engine.account_census")
    if not _boolean(census["complete"], "account_census.complete"):
        raise InvalidEvidence("engine account census does not cover the entire timed phase")
    samples = census["samples"]
    if not isinstance(samples, list) or len(samples) < 2:
        raise InvalidEvidence("engine account census needs start/end and every intervening account change")
    expected_accounts = None
    work = repeat.get("work")
    if isinstance(work, dict) and isinstance(work.get("bots"), list):
        expected_accounts = set()
        for index, bot in enumerate(work["bots"]):
            bot = _mapping(bot, f"work.bots[{index}]")
            _fields(bot, {"account"}, f"work.bots[{index}]")
            expected_accounts.add(_string(bot["account"], f"work.bots[{index}].account"))
    previous_time = None
    previous_accounts = None
    for index, sample in enumerate(samples):
        sample = _mapping(sample, f"account_census.samples[{index}]")
        _fields(sample, {"observed_monotonic_ns", "accounts"}, "account census sample")
        time = _integer(sample["observed_monotonic_ns"], "account census timestamp")
        accounts = sample["accounts"]
        if not isinstance(accounts, list) or len(accounts) != n:
            raise InvalidEvidence("engine timed account census does not match N")
        account_set = {_string(account, "account census account") for account in accounts}
        if len(account_set) != n or (expected_accounts is not None and account_set != expected_accounts):
            raise InvalidEvidence("engine timed account census contains unrelated or missing accounts")
        if previous_time is not None and time <= previous_time:
            raise InvalidEvidence("engine account census timestamps are not ordered")
        if previous_accounts is not None and previous_accounts != account_set:
            raise InvalidEvidence("engine accounts changed during the timed phase")
        if not repeat["started_monotonic_ns"] <= time <= repeat["finished_monotonic_ns"]:
            raise InvalidEvidence("engine account census sample is outside the timed phase")
        previous_time, previous_accounts = time, account_set
    if (samples[0]["observed_monotonic_ns"] != repeat["started_monotonic_ns"]
            or samples[-1]["observed_monotonic_ns"] != repeat["finished_monotonic_ns"]):
        raise InvalidEvidence("engine account census does not span the timed phase")


def _cpu_max(value: Any, label: str) -> tuple[int, int] | None:
    text = _string(value, label)
    parts = text.split()
    if len(parts) != 2:
        raise InvalidEvidence(f"{label} must use the cgroup v2 'quota period' form")
    period = _integer(int(parts[1]) if parts[1].isdigit() else None, f"{label} period", minimum=1)
    if parts[0] == "max":
        return None
    quota = _integer(int(parts[0]) if parts[0].isdigit() else None, f"{label} quota", minimum=1)
    return quota, period


def _validate_effective_limits(repeat: dict[str, Any], n: int) -> None:
    limits = _mapping(repeat["effective_limits"], "effective_limits")
    _fields(limits, {"observed_monotonic_ns", "during"}, "effective_limits")
    if _integer(limits["observed_monotonic_ns"], "effective_limits.observed_monotonic_ns") > repeat["started_monotonic_ns"]:
        raise InvalidEvidence("effective limits lack a before-observation snapshot")
    _validate_limit_snapshot(limits, repeat)
    during = limits["during"]
    if not isinstance(during, list) or not during:
        raise InvalidEvidence("effective limits lack during-observation snapshots")
    previous_time = repeat["started_monotonic_ns"] - 1
    for index, raw in enumerate(during):
        snapshot = _mapping(raw, f"effective_limits.during[{index}]")
        _fields(snapshot, {"observed_monotonic_ns"}, f"effective_limits.during[{index}]")
        time = _integer(snapshot["observed_monotonic_ns"], "effective limit snapshot timestamp")
        if not previous_time < time <= repeat["finished_monotonic_ns"]:
            raise InvalidEvidence("effective limit during snapshots are out of order or outside observation")
        previous_time = time
        _validate_limit_snapshot(snapshot, repeat)


def _validate_limit_snapshot(limits: dict[str, Any], repeat: dict[str, Any]) -> None:
    reference = repeat["identity"]["reference_id"]
    is_macos = reference in {"REF-MAC", "REF-MAC-VM-2C8G"}
    required = {"kernel"} if is_macos else {"kernel", "product_cgroup"}
    _fields(limits, required, "effective_limits")
    cpus, physical_bytes = HEADED_REFERENCES.get(
        reference, (REFERENCE_CPUS, REFERENCE_PHYSICAL_BYTES))
    product_bytes = PRODUCT_MEMORY_BYTES if reference == REFERENCE_ID else physical_bytes
    kernel = _mapping(limits["kernel"], "effective_limits.kernel")
    _fields(
        kernel,
        {
            "online_cpus",
            "proc_cpuinfo_count",
            "nproc",
            "physical_memory_bytes",
            "mem_total_bytes",
            "kernel_reserved_bytes",
            "swap_total_bytes",
            "runtime_parallelism",
        },
        "effective_limits.kernel",
    )
    online = _int_list(kernel["online_cpus"], "effective_limits.kernel.online_cpus")
    if len(online) != cpus:
        raise InvalidEvidence(f"kernel-visible CPUs do not match {reference}")
    affinity = kernel.get("affinity_cpus")
    if not is_macos or affinity is not None:
        if sorted(online) != sorted(_int_list(affinity, "effective_limits.kernel.affinity_cpus")):
            raise InvalidEvidence(f"process affinity does not match {reference}")
    if _integer(kernel["proc_cpuinfo_count"], "effective_limits.kernel.proc_cpuinfo_count") != cpus:
        raise InvalidEvidence(f"kernel CPU count does not match {reference}")
    if _integer(kernel["nproc"], "effective_limits.kernel.nproc") != cpus:
        raise InvalidEvidence(f"available CPU count does not match {reference}")
    physical = _integer(kernel["physical_memory_bytes"], "effective_limits.kernel.physical_memory_bytes")
    total = _integer(kernel["mem_total_bytes"], "effective_limits.kernel.mem_total_bytes")
    reserved = _integer(kernel["kernel_reserved_bytes"], "effective_limits.kernel.kernel_reserved_bytes")
    if physical != physical_bytes or total + reserved != physical:
        raise InvalidEvidence("kernel memory visibility does not reconcile with the reference")
    swap = _integer(kernel["swap_total_bytes"], "effective_limits.kernel.swap_total_bytes")
    if reference == REFERENCE_ID and swap != 0:
        raise InvalidEvidence("REF-LX-2C4G must have no kernel-visible swap")
    runtime = _mapping(kernel["runtime_parallelism"], "effective_limits.kernel.runtime_parallelism")
    _fields(runtime, {"product_available_parallelism", "v8_thread_pool_size", "worker_pool_size"}, "runtime_parallelism")
    for field, value in runtime.items():
        if _integer(value, f"runtime_parallelism.{field}", minimum=1) > cpus:
            raise InvalidEvidence(f"{field} exceeds the reference CPU count")
    if is_macos:
        if limits.get("platform") != "macos":
            raise InvalidEvidence("Mac references require native guest kernel observations")
        return

    cgroup = _mapping(limits["product_cgroup"], "effective_limits.product_cgroup")
    _fields(cgroup, {"path", "ancestors", "effective", "cpu_probe", "memory_probe"}, "product_cgroup")
    product = _mapping(repeat["identity"]["product"], "identity.product")
    if _string(cgroup["path"], "product_cgroup.path") != product["cgroup"]:
        raise InvalidEvidence("observed cgroup membership does not match the product process")
    ancestors = cgroup["ancestors"]
    if not isinstance(ancestors, list) or not ancestors:
        raise InvalidEvidence("cgroup ancestor limit evidence is missing")
    ancestor_sets: list[set[int]] = []
    memory_limits: list[int] = []
    swap_limits: list[int] = []
    cpu_limits: list[tuple[int, int] | None] = []
    for index, ancestor in enumerate(ancestors):
        label = f"product_cgroup.ancestors[{index}]"
        row = _mapping(ancestor, label)
        _fields(row, {"path", "cpuset_cpus", "cpu_max", "memory_max_bytes", "memory_swap_max_bytes"}, label)
        _string(row["path"], f"{label}.path")
        ancestor_sets.append(set(_int_list(row["cpuset_cpus"], f"{label}.cpuset_cpus")))
        cpu_limits.append(_cpu_max(row["cpu_max"], f"{label}.cpu_max"))
        memory_limits.append(_integer(row["memory_max_bytes"], f"{label}.memory_max_bytes", minimum=1))
        swap_limits.append(_integer(row["memory_swap_max_bytes"], f"{label}.memory_swap_max_bytes"))
    expected_cpuset = set(online)
    for values in ancestor_sets:
        expected_cpuset &= values
    effective = _mapping(cgroup["effective"], "product_cgroup.effective")
    _fields(effective, {"cpuset_cpus", "cpu_max", "memory_max_bytes", "memory_swap_max_bytes"}, "product_cgroup.effective")
    if set(_int_list(effective["cpuset_cpus"], "product_cgroup.effective.cpuset_cpus")) != expected_cpuset:
        raise InvalidEvidence("effective cpuset does not match the kernel and all cgroup ancestors")
    if len(expected_cpuset) != cpus:
        raise InvalidEvidence("effective cpuset does not expose the reference CPU count")
    expected_memory = min(memory_limits)
    expected_swap = min(swap_limits)
    if _integer(effective["memory_max_bytes"], "product_cgroup.effective.memory_max_bytes") != expected_memory:
        raise InvalidEvidence("effective memory.max does not match cgroup ancestors")
    if ((reference == REFERENCE_ID and expected_memory != product_bytes)
            or expected_memory > physical_bytes):
        raise InvalidEvidence("effective product memory.max does not match the reference")
    if _integer(effective["memory_swap_max_bytes"], "product_cgroup.effective.memory_swap_max_bytes") != expected_swap:
        raise InvalidEvidence("effective memory.swap.max does not match cgroup ancestors")
    if expected_swap != 0:
        raise InvalidEvidence("effective product swap limit is not zero")

    constrained = [limit for limit in cpu_limits if limit is not None]
    observed_effective = _cpu_max(effective["cpu_max"], "product_cgroup.effective.cpu_max")
    if constrained:
        best = min(constrained, key=lambda item: item[0] / item[1])
        if observed_effective is None or observed_effective[0] / observed_effective[1] > best[0] / best[1]:
            raise InvalidEvidence("effective cpu.max is less restrictive than an ancestor")
    elif observed_effective is not None:
        raise InvalidEvidence("effective cpu.max reports a quota absent from all ancestors")
    cpu_probe = _mapping(cgroup["cpu_probe"], "product_cgroup.cpu_probe")
    _fields(cpu_probe, {"saturated", "observed_parallelism", "effective_cpus"}, "cpu_probe")
    if not _boolean(cpu_probe["saturated"], "cpu_probe.saturated"):
        raise InvalidEvidence("CPU controller was not exercised by a saturation probe")
    if _integer(cpu_probe["observed_parallelism"], "cpu_probe.observed_parallelism", minimum=1) != cpus:
        raise InvalidEvidence("CPU saturation did not observe the reference effective limit")
    if _integer(cpu_probe["effective_cpus"], "cpu_probe.effective_cpus", minimum=1) != cpus:
        raise InvalidEvidence("CPU probe's effective capacity does not match the reference")
    memory_probe = _mapping(cgroup["memory_probe"], "product_cgroup.memory_probe")
    _fields(memory_probe, {"result", "oom_kill_delta", "peak_bytes", "limit_bytes"}, "memory_probe")
    if memory_probe["result"] != "oom-kill" or _integer(memory_probe["oom_kill_delta"], "memory_probe.oom_kill_delta") < 1:
        raise InvalidEvidence("memory limit was not enforced by the bounded allocation probe")
    if _integer(memory_probe["limit_bytes"], "memory_probe.limit_bytes") != expected_memory:
        raise InvalidEvidence("memory enforcement probe used a different limit")
    if _integer(memory_probe["peak_bytes"], "memory_probe.peak_bytes") < expected_memory:
        raise InvalidEvidence("memory probe did not reach the effective limit")


def _validate_storage(repeat: dict[str, Any], *, cold: bool) -> None:
    storage = _mapping(repeat["storage"], "storage")
    _fields(storage, {"identity", "label", "class", "device_id", "file_roots", "attribution"}, "storage")
    identity = _string(storage["identity"], "storage.identity")
    _string(storage["label"], "storage.label")
    if identity == "LX-CG38-v1" or "LX-CG38-v1" in storage["label"]:
        raise InvalidEvidence("LX-CG38-v1 is an experiment-only storage label, not a reference")
    if identity != repeat["identity"]["storage_identity"]:
        raise InvalidEvidence("storage identity differs from the configuration identity")
    _string(storage["class"], "storage.class")
    if cold and storage["class"] != "physical_slow_hdd":
        raise InvalidEvidence("REF-LX cold-start storage must identify the physical slow-HDD path")
    device = _string(storage["device_id"], "storage.device_id")
    roots = storage["file_roots"]
    if not isinstance(roots, list) or not roots:
        raise InvalidEvidence("product file-root to device attribution is missing")
    for index, root in enumerate(roots):
        label = f"storage.file_roots[{index}]"
        row = _mapping(root, label)
        _fields(row, {"root", "device_id", "conditioned"}, label)
        _string(row["root"], f"{label}.root")
        if _string(row["device_id"], f"{label}.device_id") != device:
            raise InvalidEvidence("a product file root bypasses the attributed storage device")
        if not _boolean(row["conditioned"], f"{label}.conditioned"):
            raise InvalidEvidence("a product file root is not on the conditioned storage path")
    attribution = _mapping(storage["attribution"], "storage.attribution")
    _fields(
        attribution,
        {
            "product_pid",
            "product_cgroup",
            "device_id",
            "read_ops",
            "read_bytes",
            "unconditioned_ops",
            "unconditioned_bytes",
            "files_matched",
            "device_bypassed",
        },
        "storage.attribution",
    )
    product = repeat["identity"]["product"]
    if _integer(attribution["product_pid"], "storage.attribution.product_pid", minimum=1) != product["pid"]:
        raise InvalidEvidence("storage reads are not attributed to the product PID")
    if _string(attribution["product_cgroup"], "storage.attribution.product_cgroup") != product["cgroup"]:
        raise InvalidEvidence("storage reads are not attributed to the product cgroup")
    if _string(attribution["device_id"], "storage.attribution.device_id") != device:
        raise InvalidEvidence("storage reads are attributed to a different device")
    if _integer(attribution["read_ops"], "storage.attribution.read_ops") < 1:
        raise InvalidEvidence("no product read operations were attributed")
    if _integer(attribution["read_bytes"], "storage.attribution.read_bytes") < 1:
        raise InvalidEvidence("no product read bytes were attributed")
    if _integer(attribution["files_matched"], "storage.attribution.files_matched") < 1:
        raise InvalidEvidence("no product files were matched to storage reads")
    if _integer(attribution["unconditioned_ops"], "storage.attribution.unconditioned_ops") != 0:
        raise InvalidEvidence("product issued reads on an unconditioned device")
    if _integer(attribution["unconditioned_bytes"], "storage.attribution.unconditioned_bytes") != 0:
        raise InvalidEvidence("product read bytes from an unconditioned device")
    if _boolean(attribution["device_bypassed"], "storage.attribution.device_bypassed"):
        raise InvalidEvidence("product storage path bypassed the attributed device")
    if cold:
        cold_cache = _mapping(storage.get("cold_cache"), "storage.cold_cache")
        _fields(
            cold_cache,
            {"eviction_proven", "staged_inputs_cached", "post_burst_read_ops", "post_burst_read_bytes"},
            "storage.cold_cache",
        )
        if not _boolean(cold_cache["eviction_proven"], "storage.cold_cache.eviction_proven"):
            raise InvalidEvidence("cold-start page-cache eviction is unproved")
        if _boolean(cold_cache["staged_inputs_cached"], "storage.cold_cache.staged_inputs_cached"):
            raise InvalidEvidence("staged cold-start inputs remained cached")
        if _integer(cold_cache["post_burst_read_ops"], "storage.cold_cache.post_burst_read_ops") < 1:
            raise InvalidEvidence("no attributed application reads occurred after the storage burst")
        if _integer(cold_cache["post_burst_read_bytes"], "storage.cold_cache.post_burst_read_bytes") < 1:
            raise InvalidEvidence("no attributed application read bytes followed the storage burst")


def _tick_required(tick: Any, label: str) -> dict[str, Any]:
    row = _mapping(tick, label)
    _fields(
        row,
        {
            "engine_tick",
            "emit_seq",
            "recv_seq",
            "consume_seq",
            "connected",
            "ready",
            "run_state",
            "scene_complete",
            "inventory_complete",
            "guard_id",
            "guard_visible",
            "range_predicate",
            "guard_in_operable_range",
            "world_members",
            "thieving_level",
            "lastcombat_tick",
            "handler_block",
            "delayed",
            "stunned_until",
            "action_delay_until",
            "hp",
            "food_count",
            "eat_threshold",
            "eat_delay_until_tick",
            "engine_inventory_refusal",
            "inventory_refusal_reason",
            "bank_excursion_start",
            "bank_interface_state",
            "action",
            "food_count_before",
            "consumption_accepted",
            "consumption_message",
            "consumption_message_sequence",
            "consumption_message_source",
            "tile",
            "frozen_target_id",
            "transport_wait",
        },
        label,
    )
    return row


def _validate_tick(tick: dict[str, Any], label: str) -> None:
    _integer(tick["engine_tick"], f"{label}.engine_tick")
    _integer(tick["emit_seq"], f"{label}.emit_seq", minimum=1)
    _integer(tick["recv_seq"], f"{label}.recv_seq", minimum=1)
    _integer(tick["consume_seq"], f"{label}.consume_seq", minimum=1)
    for field in (
        "connected",
        "ready",
        "scene_complete",
        "inventory_complete",
        "guard_visible",
        "guard_in_operable_range",
        "world_members",
        "delayed",
        "engine_inventory_refusal",
        "bank_excursion_start",
        "consumption_accepted",
    ):
        _boolean(tick[field], f"{label}.{field}")
    _string(tick["run_state"], f"{label}.run_state")
    guard = _string(tick["guard_id"], f"{label}.guard_id")
    if guard not in ALLOWED_GUARDS:
        raise InvalidEvidence(f"{label}.guard_id is not one of the configured Guard ids")
    if tick["range_predicate"] != RANGE_PREDICATE:
        raise InvalidEvidence(f"{label}.range_predicate must be {RANGE_PREDICATE}")
    _integer(tick["thieving_level"], f"{label}.thieving_level")
    lastcombat = tick["lastcombat_tick"]
    if type(lastcombat) is not int:
        raise InvalidEvidence(f"{label}.lastcombat_tick must be an integer")
    _integer(tick["stunned_until"], f"{label}.stunned_until")
    _integer(tick["action_delay_until"], f"{label}.action_delay_until")
    _number(tick["hp"], f"{label}.hp")
    _integer(tick["food_count"], f"{label}.food_count")
    _integer(tick["food_count_before"], f"{label}.food_count_before")
    _string(tick["bank_interface_state"], f"{label}.bank_interface_state", nonempty=False)
    _string(tick["action"], f"{label}.action", nonempty=False)
    _string(tick["frozen_target_id"], f"{label}.frozen_target_id", nonempty=False)
    tile = tick["tile"]
    if not isinstance(tile, list) or len(tile) != 3:
        raise InvalidEvidence(f"{label}.tile must be [x,z,level]")
    for index, value in enumerate(tile):
        if type(value) is not int:
            raise InvalidEvidence(f"{label}.tile[{index}] must be an integer")
    threshold = _mapping(tick["eat_threshold"], f"{label}.eat_threshold")
    _fields(
        threshold,
        {"captured", "max_hp", "heal", "min_hp", "returned_hp", "loadout_unchanged"},
        f"{label}.eat_threshold",
    )
    if not _boolean(threshold["captured"], f"{label}.eat_threshold.captured"):
        raise InvalidEvidence(f"{label} is missing the native eat threshold capture")
    for field in ("max_hp", "heal", "min_hp", "returned_hp"):
        _number(threshold[field], f"{label}.eat_threshold.{field}")
    if not _boolean(threshold["loadout_unchanged"], f"{label}.eat_threshold.loadout_unchanged"):
        raise InvalidEvidence(f"{label} eat threshold was not captured for the unchanged loadout")
    eat_until = tick["eat_delay_until_tick"]
    if eat_until is not None and type(eat_until) is not int:
        raise InvalidEvidence(f"{label}.eat_delay_until_tick must be an integer or null")
    refusal = tick["engine_inventory_refusal"]
    reason = tick["inventory_refusal_reason"]
    if refusal:
        _string(reason, f"{label}.inventory_refusal_reason")
    elif reason is not None:
        raise InvalidEvidence(f"{label} has an inventory-refusal reason without a refusal on this tick")
    for field in ("consumption_message", "consumption_message_source"):
        value = tick[field]
        if value is not None and not isinstance(value, str):
            raise InvalidEvidence(f"{label}.{field} must be a string or null")
    sequence = tick["consumption_message_sequence"]
    if sequence is not None:
        _integer(sequence, f"{label}.consumption_message_sequence", minimum=1)


def _transport_progress(wait: Any, label: str) -> bool:
    if wait is None:
        return False
    row = _mapping(wait, f"{label}.transport_wait")
    _fields(row, {"content_step", "pinned", "remaining_before", "remaining_after"}, f"{label}.transport_wait")
    _string(row["content_step"], f"{label}.transport_wait.content_step")
    if not _boolean(row["pinned"], f"{label}.transport_wait.pinned"):
        raise InvalidEvidence(f"{label} transport wait is not tied to pinned content")
    before = _integer(row["remaining_before"], f"{label}.transport_wait.remaining_before")
    after = _integer(row["remaining_after"], f"{label}.transport_wait.remaining_after")
    return after < before


def _attempt_events(bot: dict[str, Any], label: str) -> list[dict[str, Any]]:
    raw = bot["attempt_witnesses"]
    if not isinstance(raw, list):
        raise InvalidEvidence(f"{label}.attempt_witnesses must be an array")
    required = {"message_sequence", "engine_tick", "account", "target_id", "message", "message_source"}
    unique: dict[int, dict[str, Any]] = {}
    for index, event in enumerate(raw):
        event = _mapping(event, f"{label}.attempt_witnesses[{index}]")
        _fields(event, required, f"{label}.attempt_witnesses[{index}]")
        sequence = _integer(event["message_sequence"], f"{label}.attempt_witnesses[{index}].message_sequence", minimum=1)
        _integer(event["engine_tick"], f"{label}.attempt_witnesses[{index}].engine_tick")
        _string(event["account"], f"{label}.attempt_witnesses[{index}].account")
        _string(event["target_id"], f"{label}.attempt_witnesses[{index}].target_id")
        _string(event["message"], f"{label}.attempt_witnesses[{index}].message", nonempty=False)
        _string(event["message_source"], f"{label}.attempt_witnesses[{index}].message_source", nonempty=False)
        prior = unique.get(sequence)
        if prior is not None and prior != event:
            raise InvalidEvidence(f"{label} has conflicting content for one message sequence")
        unique[sequence] = event
    return list(unique.values())


def _validate_closing_emission(
    raw_closing: Any, last_tick: dict[str, Any], label: str, failures: list[str]
) -> None:
    closing = _mapping(raw_closing, f"{label}.closing_emission")
    _fields(
        closing,
        {"engine_tick", "emit_seq", "recv_seq", "consume_seq", "last_window_consumed"},
        f"{label}.closing_emission",
    )
    for field in ("emit_seq", "recv_seq", "consume_seq"):
        _integer(closing[field], f"{label}.closing_emission.{field}", minimum=1)
    if closing["emit_seq"] != last_tick["emit_seq"] + 1:
        raise InvalidEvidence(f"{label} lacks the post-close settlement emission")
    if closing["recv_seq"] != closing["emit_seq"]:
        raise InvalidEvidence(f"{label} closing emission has no receive correspondence")
    if _integer(closing["engine_tick"], f"{label}.closing_emission.engine_tick") != last_tick["engine_tick"] + 1:
        raise InvalidEvidence(f"{label} settlement is not the next engine tick")
    if closing["consume_seq"] > closing["emit_seq"]:
        raise InvalidEvidence(f"{label} closing consume sequence exceeds the settlement emission")
    if closing["consume_seq"] < last_tick["emit_seq"]:
        failures.append(f"{label} did not consume every in-window emission before close")
    if not _boolean(closing["last_window_consumed"], f"{label}.closing_emission.last_window_consumed"):
        failures.append(f"{label} final in-window emission was not consumed before settlement")
    if closing["emit_seq"] - closing["consume_seq"] >= 2:
        failures.append(f"{label} closing emission ingest lag reached two ticks")


def _eat_support(tick: dict[str, Any], label: str, previous_sequence: int,
                 failures: list[str]) -> tuple[int, int, bool]:
    valid = (
        tick["hp"] <= tick["eat_threshold"]["returned_hp"]
        and tick["food_count_before"] > 0
        and tick["consumption_accepted"]
        and tick["food_count"] < tick["food_count_before"]
        and bool(tick["consumption_message"])
        and tick["consumption_message_source"] == CONSUMPTION_SOURCE
        and tick["consumption_message_sequence"] is not None
        and tick["consumption_message_sequence"] > previous_sequence
    )
    if not valid:
        failures.append(f"{label} eat lacks qualifying HP, inventory, or a new content consumption message")
    until = tick["eat_delay_until_tick"]
    if until is None or until < tick["engine_tick"]:
        raise InvalidEvidence(f"{label} lacks the observed eat-delay engine clock")
    if not valid:
        return max(until, tick["action_delay_until"]), previous_sequence, False
    return max(until, tick["action_delay_until"]), tick["consumption_message_sequence"], True


def _bank_start(tick: dict[str, Any]) -> bool:
    return tick["bank_excursion_start"] and (
        tick["food_count"] <= 3 or tick["engine_inventory_refusal"]
    )


def _route_progress(tick: dict[str, Any], previous: dict[str, Any] | None,
                    bank_active: bool, label: str, failures: list[str]) -> bool:
    if previous is None:
        raise InvalidEvidence(f"{label} movement has no preceding route state")
    target = tick["frozen_target_id"]
    if tick["guard_in_operable_range"] and (target in ALLOWED_GUARDS or not bank_active):
        failures.append(f"{label} moved while the Guard was in operable range")
    if target not in ALLOWED_GUARDS and not bank_active:
        failures.append(f"{label} movement targets neither a configured Guard nor a justified bank")
    route_frozen = bool(target) and target == previous["frozen_target_id"]
    replan = tick.get("route_replan")
    if replan is not None:
        replan = _mapping(replan, f"{label}.route_replan")
        _fields(replan, {"reason", "previous_target_id", "origin_tile"}, f"{label}.route_replan")
        if replan["reason"] not in {"target_changed", "collision_changed"}:
            raise InvalidEvidence(f"{label} replan lacks a named observed target/collision change")
        route_frozen = (
            replan["previous_target_id"] == previous["frozen_target_id"]
            and replan["origin_tile"] == previous["tile"]
            and bool(target)
            and (replan["reason"] == "collision_changed" or target != previous["frozen_target_id"])
            and (target in ALLOWED_GUARDS or bank_active)
        )
    if tick["tile"] != previous["tile"] and route_frozen:
        return True
    return _transport_progress(tick["transport_wait"], label)


def score_work_oracle(
    work: Any, *, expected_population: int | None = None
) -> dict[str, Any]:
    failures: list[str] = []
    workload_issues: list[str] = []
    pacing_invalid = False
    try:
        root = _mapping(work, "work")
        _fields(
            root,
            {
                "schema",
                "tick_order_errors",
                "duplicate_ticks",
                "missing_consumed_ticks",
                "max_ingest_lag_ticks",
                "halves",
                "bots",
            },
            "work",
        )
        if root["schema"] != W_OBSERVATION_SCHEMA:
            raise InvalidEvidence(f"work.schema must be {W_OBSERVATION_SCHEMA}")
        for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks", "max_ingest_lag_ticks"):
            value = _integer(root[field], f"work.{field}")
            if value > 0 and field != "max_ingest_lag_ticks":
                failures.append(f"work.{field}={value}")
        if root["max_ingest_lag_ticks"] >= 2:
            failures.append("ingest lag reached two ticks")
        halves = root["halves"]
        if not isinstance(halves, list) or len(halves) != 2:
            raise InvalidEvidence("work.halves must contain the two 30-second halves")
        half_values: list[dict[str, Any]] = []
        for index, half in enumerate(halves):
            label = f"work.halves[{index}]"
            row = _mapping(half, label)
            _fields(
                row,
                {
                    "emitted_ticks",
                    "consumed_ticks",
                    "tick_order_errors",
                    "duplicate_ticks",
                    "missing_consumed_ticks",
                    "max_ingest_lag_ticks",
                },
                label,
            )
            emitted = _integer(row["emitted_ticks"], f"{label}.emitted_ticks")
            consumed = _integer(row["consumed_ticks"], f"{label}.consumed_ticks")
            for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks"):
                if _integer(row[field], f"{label}.{field}") > 0:
                    failures.append(f"{label}.{field} is nonzero")
            lag = _integer(row["max_ingest_lag_ticks"], f"{label}.max_ingest_lag_ticks")
            if lag >= 2:
                failures.append(f"{label} ingest lag reached two ticks")
            if emitted < 49:
                pacing_invalid = True
            if consumed < emitted:
                failures.append(f"{label} did not consume every emitted tick")
            half_values.append({"emitted_ticks": emitted, "consumed_ticks": consumed})

        bots = root["bots"]
        if not isinstance(bots, list) or not bots:
            raise InvalidEvidence("work.bots must contain every measured bot")
        if expected_population is not None and len(bots) != expected_population:
            raise InvalidEvidence(
                f"work.bots has {len(bots)} account traces; expected {expected_population}"
            )
        accounts: set[str] = set()
        bot_results: list[dict[str, Any]] = []
        total_attempts = 0
        support_by_half = [0, 0]
        for bot_index, raw_bot in enumerate(bots):
            label = f"work.bots[{bot_index}]"
            bot = _mapping(raw_bot, label)
            _fields(bot, {"account", "ticks", "attempt_witnesses", "closing_emission"}, label)
            account = _string(bot["account"], f"{label}.account")
            if account in accounts:
                raise InvalidEvidence(f"duplicate account in W trace: {account}")
            accounts.add(account)
            raw_ticks = bot["ticks"]
            if not isinstance(raw_ticks, list) or not raw_ticks:
                raise InvalidEvidence(f"{label}.ticks must contain the complete observation window")
            ticks = [_tick_required(tick, f"{label}.ticks[{index}]") for index, tick in enumerate(raw_ticks)]
            for index, tick in enumerate(ticks):
                _validate_tick(tick, f"{label}.ticks[{index}]")
            if len(ticks) != sum(item["emitted_ticks"] for item in half_values):
                raise InvalidEvidence(f"{label}.ticks does not cover every in-window engine emission")
            for index in range(1, len(ticks)):
                previous = ticks[index - 1]
                current = ticks[index]
                if current["engine_tick"] <= previous["engine_tick"]:
                    failures.append(f"{label} engine tick order is not strictly increasing")
                if current["emit_seq"] != previous["emit_seq"] + 1:
                    failures.append(f"{label} engine emit sequence has a gap or duplicate")
                if current["recv_seq"] != previous["recv_seq"] + 1:
                    raise InvalidEvidence(f"{label} receive sequence is not a complete one-to-one mapping")
                if current["consume_seq"] <= previous["consume_seq"]:
                    failures.append(f"{label} consumed sequence is duplicate or out of order")
            for tick_index, tick in enumerate(ticks):
                if tick["emit_seq"] != tick["recv_seq"]:
                    raise InvalidEvidence(f"{label}.ticks[{tick_index}] has no one-to-one emit/receive mapping")
                if tick["consume_seq"] > tick["emit_seq"]:
                    raise InvalidEvidence(f"{label}.ticks[{tick_index}] consume sequence exceeds emission")
                lag = tick["emit_seq"] - tick["consume_seq"]
                if lag >= 2:
                    failures.append(f"{label}.ticks[{tick_index}] ingest lag reached two ticks")

            _validate_closing_emission(bot["closing_emission"], ticks[-1], label, failures)
            tick_by_engine = {tick["engine_tick"]: tick for tick in ticks}
            closing_tick = bot["closing_emission"]["engine_tick"]
            valid_attempts = [
                event for event in _attempt_events(bot, label)
                if event["account"] == account
                and event["target_id"] in ALLOWED_GUARDS
                and event["message"] == ATTEMPT_MESSAGE
                and event["message_source"] == ATTEMPT_SOURCE
                and (
                    (event["engine_tick"] in tick_by_engine
                     and event["target_id"] == tick_by_engine[event["engine_tick"]]["guard_id"])
                    or (event["engine_tick"] == closing_tick
                        and event["target_id"] == ticks[-1]["guard_id"])
                )
            ]
            support: set[int] = set()
            due_ticks: list[int] = []
            previous = None
            bank_active = False
            last_eat_until = 0
            last_eat_sequence = 0
            last_eat_valid = False
            boundary = bot.get("pre_window")
            if boundary is not None:
                boundary = _mapping(boundary, f"{label}.pre_window")
                _fields(boundary, {"tick"}, f"{label}.pre_window")
                previous = _tick_required(boundary["tick"], f"{label}.pre_window.tick")
                _validate_tick(previous, f"{label}.pre_window.tick")
                if previous["engine_tick"] + 1 != ticks[0]["engine_tick"]:
                    raise InvalidEvidence(f"{label} pre-window state is not the preceding tick boundary")
                bank_start = boundary.get("bank_start")
                if bank_start is not None:
                    bank_start = _tick_required(bank_start, f"{label}.pre_window.bank_start")
                    _validate_tick(bank_start, f"{label}.pre_window.bank_start")
                    if not _bank_start(bank_start) or bank_start["engine_tick"] > previous["engine_tick"]:
                        raise InvalidEvidence(f"{label} pre-window bank exception has no justified opening")
                    bank_active = previous["food_count"] < 22 or previous["bank_interface_state"] != "closed"
                accepted_eat = boundary.get("accepted_eat")
                if accepted_eat is not None:
                    accepted_eat = _tick_required(accepted_eat, f"{label}.pre_window.accepted_eat")
                    _validate_tick(accepted_eat, f"{label}.pre_window.accepted_eat")
                    if accepted_eat["action"] != "eat" or accepted_eat["engine_tick"] > previous["engine_tick"]:
                        raise InvalidEvidence(f"{label} pre-window eat does not precede the observation")
                    last_eat_until, last_eat_sequence, last_eat_valid = _eat_support(
                        accepted_eat, f"{label}.pre_window.accepted_eat", 0, failures)
            eligible_ticks = 0
            for index, tick in enumerate(ticks):
                current_tick = tick["engine_tick"]
                tick_label = f"{label}.ticks[{index}]"
                if not tick["connected"] or not tick["ready"] or tick["run_state"] != "Running":
                    failures.append(f"{tick_label} disconnected, unready, or stopped while W was timed")
                if not tick["scene_complete"] or not tick["inventory_complete"]:
                    raise InvalidEvidence(f"{tick_label} scene or inventory observation is incomplete")
                if not tick["world_members"] or tick["thieving_level"] < 40:
                    workload_issues.append(f"{tick_label} is not eligible for the configured Guard workload")
                if tick["handler_block"] not in (None, "afk_event"):
                    raise InvalidEvidence(f"{tick_label} uses an unnamed handler-block exemption")
                action = tick["action"]
                if action not in {"none", "eat", "bank", "move"}:
                    raise InvalidEvidence(f"{tick_label}.action is not a named W action")
                bank_walk = action == "move" and tick["frozen_target_id"] not in ALLOWED_GUARDS
                if bank_walk and (tick["food_count"] <= 3 or tick["engine_inventory_refusal"]):
                    bank_active = True
                if tick["engine_inventory_refusal"] and not tick["bank_excursion_start"] and not bank_walk:
                    failures.append(f"{tick_label} inventory refusal did not open a bank exception")
                if tick["bank_excursion_start"]:
                    if action not in {"bank", "move"} or not _bank_start(tick):
                        failures.append(f"{tick_label} bank exception started without food <= 3 or same-tick refusal")
                    else:
                        bank_active = True
                if action == "eat":
                    last_eat_until, last_eat_sequence, last_eat_valid = _eat_support(
                        tick, tick_label, last_eat_sequence, failures)
                    if last_eat_valid and last_eat_until > current_tick:
                        support.add(index)
                elif tick["consumption_accepted"] or tick["consumption_message"] is not None:
                    failures.append(f"{tick_label} reports consumption outside an eat action")
                if tick["eat_delay_until_tick"] is not None and current_tick < tick["eat_delay_until_tick"]:
                    if last_eat_until < tick["eat_delay_until_tick"]:
                        raise InvalidEvidence(f"{tick_label} eat delay has no prior accepted eat")
                eat_active = last_eat_valid and current_tick < last_eat_until
                if eat_active:
                    support.add(index)
                if action == "bank":
                    if not bank_active:
                        failures.append(f"{tick_label} bank action has no recorded start condition")
                    if previous is None:
                        raise InvalidEvidence(f"{tick_label} bank progress has no preceding state")
                    progressed = (
                        tick["bank_interface_state"] != previous["bank_interface_state"]
                        or abs(tick["food_count"] - 22) < abs(previous["food_count"] - 22)
                    )
                    if not progressed:
                        failures.append(f"{tick_label} bank tick did not change interface or move food toward 22")
                    elif bank_active:
                        support.add(index)
                if action == "move":
                    if _route_progress(tick, previous, bank_active, tick_label, failures):
                        support.add(index)
                    else:
                        failures.append(f"{tick_label} move tick changed neither tile on frozen target nor pinned wait")
                elif tick["transport_wait"] is not None:
                    raise InvalidEvidence(f"{tick_label} reports a transport wait outside a move action")
                if (not tick["guard_in_operable_range"] and action != "move"
                        and not (bank_active and action == "bank") and not eat_active):
                    failures.append(f"{tick_label} remained out of range without a progressing route or pinned wait")
                if bank_active and action == "none" and not eat_active:
                    failures.append(f"{tick_label} bank excursion made no progress")
                if (
                    action == "none" and index not in support and not bank_active
                    and tick["guard_visible"] and tick["guard_in_operable_range"]
                    and tick["connected"] and tick["ready"] and tick["run_state"] == "Running"
                    and tick["scene_complete"] and tick["inventory_complete"]
                    and tick["world_members"] and tick["thieving_level"] >= 40
                    and tick["lastcombat_tick"] + 8 <= current_tick
                    and tick["handler_block"] is None and not tick["delayed"]
                    and tick["stunned_until"] <= current_tick
                    and tick["action_delay_until"] <= current_tick
                ):
                    due_ticks.append(current_tick)
                    eligible_ticks += 1
                if tick["food_count"] >= 22 and tick["bank_interface_state"] == "closed":
                    bank_active = False
                previous = tick

            if eligible_ticks == 0:
                workload_issues.append(f"{account} had no eligible Guard work")
            for due in due_ticks:
                if not any(event["engine_tick"] in (due, due + 1)
                           and event["target_id"] == tick_by_engine[due]["guard_id"]
                           for event in valid_attempts):
                    failures.append(f"{account} had an eligible due tick {due} without its content-message attempt")
            in_window_attempts = [event for event in valid_attempts if event["engine_tick"] in tick_by_engine]
            bot_halves = []
            start = 0
            for half_index, half in enumerate(half_values):
                end = start + half["emitted_ticks"]
                half_ticks = {tick["engine_tick"] for tick in ticks[start:end]}
                count = sum(event["engine_tick"] in half_ticks for event in in_window_attempts)
                support_count = sum(start <= index < end for index in support)
                support_by_half[half_index] += support_count
                minimum = (half["emitted_ticks"] - support_count) // 12
                if minimum < 1:
                    workload_issues.append(f"{account} half {half_index + 1} has no content-derived minimum attempt")
                if count < minimum:
                    failures.append(f"{account} half {half_index + 1} has {count} attempts, below floor {minimum}")
                bot_halves.append({**half, "support_ticks": support_count,
                                   "minimum_pick_attempts": minimum, "pick_attempts": count})
                start = end
            total_attempts += len(in_window_attempts)
            bot_results.append({"account": account, "eligible_ticks": eligible_ticks,
                                "attempts": len(in_window_attempts), "halves": bot_halves})

        if failures:
            status = "FAIL"
        elif pacing_invalid:
            status = "INVALID_ENGINE_PACING"
        elif workload_issues:
            status = "INVALID_WORKLOAD"
        else:
            status = "PASS"
        return {
            "status": status,
            "attempts": total_attempts,
            "support_ticks_per_half": support_by_half,
            "halves": [
                {
                    key: sum(bot["halves"][index][key] for bot in bot_results)
                    for key in ("emitted_ticks", "consumed_ticks", "support_ticks",
                                "minimum_pick_attempts", "pick_attempts")
                }
                for index, half in enumerate(half_values)
            ],
            "bots": bot_results,
            "failures": failures,
            "invalid_reasons": (
                ["fewer than 49 engine emissions in a 30-second half"] if pacing_invalid else []
            ),
            "workload_issues": workload_issues,
        }
    except InvalidEvidence as exc:
        return {
            "status": "INVALID",
            "attempts": 0,
            "halves": [],
            "bots": [],
            "failures": failures,
            "workload_issues": workload_issues,
            "invalid_reasons": [str(exc)],
        }


def _score_idle_work(work: Any, expected_population: int) -> dict[str, Any]:
    try:
        root = _mapping(work, "work")
        _fields(
            root,
            {"schema", "tick_order_errors", "duplicate_ticks", "missing_consumed_ticks", "max_ingest_lag_ticks", "halves", "bots"},
            "work",
        )
        if root["schema"] != W_OBSERVATION_SCHEMA:
            raise InvalidEvidence(f"work.schema must be {W_OBSERVATION_SCHEMA}")
        failures: list[str] = []
        pacing_invalid = False
        for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks"):
            if _integer(root[field], f"work.{field}"):
                failures.append(f"work.{field} is nonzero")
        if _integer(root["max_ingest_lag_ticks"], "work.max_ingest_lag_ticks") >= 2:
            failures.append("ingest lag reached two ticks")
        halves = root["halves"]
        if not isinstance(halves, list) or len(halves) != 2:
            raise InvalidEvidence("idle work requires two 30-second halves")
        summary = []
        for index, half in enumerate(halves):
            half = _mapping(half, f"work.halves[{index}]")
            _fields(
                half,
                {"emitted_ticks", "consumed_ticks", "tick_order_errors", "duplicate_ticks", "missing_consumed_ticks", "max_ingest_lag_ticks"},
                f"work.halves[{index}]",
            )
            emitted = _integer(half["emitted_ticks"], f"work.halves[{index}].emitted_ticks")
            consumed = _integer(half["consumed_ticks"], f"work.halves[{index}].consumed_ticks")
            if emitted < 49:
                pacing_invalid = True
            if consumed < emitted:
                failures.append(f"half {index + 1} has unconsumed emissions")
            if any(
                _integer(half[field], f"work.halves[{index}].{field}")
                for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks")
            ):
                failures.append(f"half {index + 1} has tick-order or consumption errors")
            if _integer(half["max_ingest_lag_ticks"], f"work.halves[{index}].max_ingest_lag_ticks") >= 2:
                failures.append(f"half {index + 1} ingest lag reached two ticks")
            summary.append({"emitted_ticks": emitted, "consumed_ticks": consumed})
        bots = root["bots"]
        if not isinstance(bots, list) or not bots:
            raise InvalidEvidence("idle work requires one observation row per bot")
        if len(bots) != expected_population:
            raise InvalidEvidence(
                f"work.bots has {len(bots)} account traces; expected {expected_population}"
            )
        expected_ticks = sum(item["emitted_ticks"] for item in summary)
        accounts: set[str] = set()
        for index, raw_bot in enumerate(bots):
            label = f"work.bots[{index}]"
            bot = _mapping(raw_bot, label)
            _fields(bot, {"account", "ticks", "closing_emission"}, label)
            account = _string(bot["account"], f"{label}.account")
            if account in accounts:
                raise InvalidEvidence(f"duplicate account in idle trace: {account}")
            accounts.add(account)
            raw_ticks = bot["ticks"]
            if not isinstance(raw_ticks, list) or len(raw_ticks) != expected_ticks:
                raise InvalidEvidence(f"{label}.ticks does not cover every in-window engine emission")
            if not raw_ticks:
                raise InvalidEvidence(f"{label}.ticks must contain at least one in-window emission")
            ticks = []
            for tick_index, raw_tick in enumerate(raw_ticks):
                tick_label = f"{label}.ticks[{tick_index}]"
                tick = _mapping(raw_tick, tick_label)
                _fields(
                    tick,
                    {"engine_tick", "emit_seq", "recv_seq", "consume_seq", "connected", "ready", "run_state"},
                    tick_label,
                )
                connected = _boolean(tick["connected"], f"{tick_label}.connected")
                ready = _boolean(tick["ready"], f"{tick_label}.ready")
                _string(tick["run_state"], f"{tick_label}.run_state")
                if not connected or not ready:
                    failures.append(f"{tick_label} disconnected or unready while idle was timed")
                tick = {
                    "engine_tick": _integer(tick["engine_tick"], f"{tick_label}.engine_tick", minimum=0),
                    "emit_seq": _integer(tick["emit_seq"], f"{tick_label}.emit_seq", minimum=1),
                    "recv_seq": _integer(tick["recv_seq"], f"{tick_label}.recv_seq", minimum=1),
                    "consume_seq": _integer(tick["consume_seq"], f"{tick_label}.consume_seq", minimum=1),
                }
                if tick["emit_seq"] != tick["recv_seq"]:
                    raise InvalidEvidence(f"{tick_label} has no one-to-one emit/receive mapping")
                if tick["consume_seq"] > tick["emit_seq"]:
                    raise InvalidEvidence(f"{tick_label} consume sequence exceeds emission")
                if tick["emit_seq"] - tick["consume_seq"] >= 2:
                    failures.append(f"{tick_label} ingest lag reached two ticks")
                if ticks:
                    previous = ticks[-1]
                    if tick["engine_tick"] <= previous["engine_tick"]:
                        failures.append(f"{label} engine tick order is not strictly increasing")
                    if tick["emit_seq"] != previous["emit_seq"] + 1:
                        failures.append(f"{label} engine emit sequence has a gap or duplicate")
                    if tick["recv_seq"] != previous["recv_seq"] + 1:
                        raise InvalidEvidence(f"{label} receive sequence is not a complete one-to-one mapping")
                    if tick["consume_seq"] <= previous["consume_seq"]:
                        failures.append(f"{label} consumed sequence is duplicate or out of order")
                ticks.append(tick)
            _validate_closing_emission(bot["closing_emission"], ticks[-1], label, failures)
        status = "FAIL" if failures else "INVALID_ENGINE_PACING" if pacing_invalid else "PASS"
        return {"status": status, "failures": failures, "halves": summary}
    except InvalidEvidence as exc:
        return {"status": "INVALID", "failures": [], "invalid_reasons": [str(exc)], "halves": []}


def _array(value: Any, label: str) -> list[Any]:
    if not isinstance(value, list):
        raise InvalidEvidence(f"{label} must be an array")
    return value


def _image(raw: Any, presented: int, label: str) -> dict[str, Any]:
    image = _mapping(raw, label)
    _fields(image, {"account", "sequence", "produced_ns", "camera_sequence", "yaw",
                    "pitch", "player_position", "content_witness"}, label)
    _string(image["account"], f"{label}.account")
    _integer(image["sequence"], f"{label}.sequence", minimum=1)
    if _integer(image["produced_ns"], f"{label}.produced_ns") > presented:
        raise InvalidEvidence("delivered image was produced after presentation")
    _integer(image["camera_sequence"], f"{label}.camera_sequence")
    if _integer(image["yaw"], f"{label}.yaw") > 2047:
        raise InvalidEvidence("image yaw is outside 0..2047")
    _integer(image["pitch"], f"{label}.pitch")
    position = _array(image["player_position"], f"{label}.player_position")
    if len(position) != 3:
        raise InvalidEvidence("player_position must contain x, z, level")
    for coordinate in position:
        _integer(coordinate, "player position coordinate")
    if re.fullmatch(r"[0-9a-f]{64}", _string(image["content_witness"], "content witness")) is None:
        raise InvalidEvidence("rendered-content witness must be a SHA-256 digest")
    return image


def _frame_manifest(root: dict[str, Any]) -> None:
    manifest = _mapping(root["manifest"], "F.manifest")
    _fields(manifest, {"geometry", "scale", "backend", "display_id", "layout_id",
                       "render_policy", "visible", "occluded", "production_source",
                       "presentation_source", "camera_source", "witness_method",
                       "witness_region"}, "F.manifest")
    for field in ("backend", "display_id", "layout_id", "render_policy", "production_source",
                  "presentation_source", "camera_source"):
        _string(manifest[field], f"F.manifest.{field}")
    if (not _boolean(manifest["visible"], "visible")
            or _boolean(manifest["occluded"], "occluded")):
        raise InvalidEvidence("F requires a visible unoccluded window")
    if _number(manifest["scale"], "scale") <= 0:
        raise InvalidEvidence("window scale must be positive")
    geometry = _array(manifest["geometry"], "geometry")
    if len(geometry) != 2:
        raise InvalidEvidence("geometry must contain width and height")
    for dimension in geometry:
        _integer(dimension, "window dimension", minimum=1)
    region = _array(manifest["witness_region"], "witness_region")
    if manifest["witness_method"] != "rendered-pixel-sha256" or len(region) != 4:
        raise InvalidEvidence("F needs a bounded rendered-pixel SHA-256 witness")
    for coordinate in region:
        _integer(coordinate, "witness region coordinate")
    if (region[2] == 0 or region[3] == 0
            or region[0] + region[2] > geometry[0] or region[1] + region[3] > geometry[1]):
        raise InvalidEvidence("rendered witness region is empty or outside the fixed geometry")


def score_frame_oracle(observation: Any) -> dict[str, Any]:
    """Score delivered source images, never callback or requested-frame counters."""
    failures: list[str] = []
    try:
        root = _mapping(observation, "F")
        _fields(root, {"schema", "lane", "n", "clock_id", "production_clock_id",
                       "camera_clock_id", "presentation_clock_id", "window_start_ns",
                       "window_end_ns", "warmup_started_ns", "bots", "selected_account",
                       "manifest", "pre_window_deliveries", "presentations", "camera_changes"}, "F")
        if root["schema"] != F_OBSERVATION_SCHEMA or root["lane"] not in {"F-selected", "F-rotating"}:
            raise InvalidEvidence("unsupported F schema or lane")
        if _integer(root["n"], "F.n") != 10:
            raise InvalidEvidence("F requires N=10, independent of rendered capacity")
        clock = _string(root["clock_id"], "F.clock_id")
        if any(root[field] != clock for field in
               ("production_clock_id", "camera_clock_id", "presentation_clock_id")):
            raise InvalidEvidence("F production, acceptance and presentation clocks differ")
        start = _integer(root["window_start_ns"], "F.window_start_ns")
        end = _integer(root["window_end_ns"], "F.window_end_ns")
        if end - start not in {30 * NS, 60 * NS}:
            raise InvalidEvidence("F observation must contain 30 or 60 fixed one-second bins")
        if start - _integer(root["warmup_started_ns"], "warmup_started_ns") < 10 * NS:
            raise InvalidEvidence("F lacks ten seconds of warmup")
        _frame_manifest(root)
        accounts: set[str] = set()
        for raw_bot in _array(root["bots"], "F.bots"):
            bot = _mapping(raw_bot, "F bot")
            _fields(bot, {"account", "ready"}, "F bot")
            account = _string(bot["account"], "F bot account")
            if account in accounts:
                raise InvalidEvidence("duplicate F account")
            accounts.add(account)
            if not _boolean(bot["ready"], "F bot ready"):
                failures.append(f"{account} is not ready")
        if len(accounts) != 10 or root["selected_account"] not in accounts:
            raise InvalidEvidence("F must identify all ten bots and the fixed selected account")
        selected = root["lane"] == "F-selected"
        targets = {root["selected_account"]} if selected else accounts
        age_limit = 100_000_000 if selected else NS
        bin_count = (end - start) // NS
        fresh_bins = {account: [0] * bin_count for account in sorted(targets)}
        presentation_bins = [0] * bin_count
        latest: dict[str, dict[str, Any]] = {}
        for raw in _array(root["pre_window_deliveries"], "F.pre_window_deliveries"):
            row = _mapping(raw, "pre-window delivery")
            _fields(row, {"presented_ns", "image"}, "pre-window delivery")
            time = _integer(row["presented_ns"], "pre-window presented_ns")
            image = _image(row["image"], time, "pre-window image")
            if time >= start or image["account"] not in targets or image["account"] in latest:
                raise InvalidEvidence("F requires exactly the last pre-window delivery per target bot")
            latest[image["account"]] = image
        if latest.keys() != targets:
            raise InvalidEvidence("F is missing retained pre-window delivery history")
        initial = latest.copy()
        changes: dict[str, list[dict[str, Any]]] = {account: [] for account in targets}
        for raw in _array(root["camera_changes"], "F.camera_changes"):
            change = _mapping(raw, "camera change")
            _fields(change, {"account", "requested_ns", "accepted_ns", "sequence", "old_yaw",
                             "new_yaw", "old_pitch", "new_pitch", "old_player_position",
                             "new_player_position"}, "camera change")
            account = _string(change["account"], "camera account")
            if account not in targets:
                raise InvalidEvidence("camera stimulus names a bot outside its lane")
            requested = _integer(change["requested_ns"], "camera.requested_ns")
            accepted = _integer(change["accepted_ns"], "camera.accepted_ns")
            if not start <= requested <= accepted < end:
                raise InvalidEvidence("camera acceptance is outside the observation or before request")
            _integer(change["sequence"], "camera.sequence", minimum=1)
            for field in ("old_yaw", "new_yaw", "old_pitch", "new_pitch"):
                _integer(change[field], f"camera.{field}")
            if max(change["old_yaw"], change["new_yaw"]) > 2047:
                raise InvalidEvidence("camera yaw is outside 0..2047")
            for field in ("old_player_position", "new_player_position"):
                position = _array(change[field], f"camera.{field}")
                if len(position) != 3:
                    raise InvalidEvidence("camera position must contain x, z, level")
                for coordinate in position:
                    _integer(coordinate, "camera position coordinate")
            changes[account].append(change)
        for account, events in changes.items():
            expected_times = list(range(start + 5 * NS, end, 5 * NS))
            if [event["requested_ns"] for event in events] != expected_times:
                failures.append(f"{account} camera stimulus schedule is incomplete or out of order")
            previous = initial[account]
            previous_accepted = start - 1
            for index, event in enumerate(events):
                delta = 512 if index % 2 == 0 else -512
                if (event["sequence"] != previous["camera_sequence"] + 1
                        or event["accepted_ns"] <= previous_accepted
                        or event["old_yaw"] != previous["yaw"]
                        or (event["new_yaw"] - event["old_yaw"]) % 2048 != delta % 2048
                        or event["new_pitch"] != event["old_pitch"]
                        or event["new_player_position"] != event["old_player_position"]):
                    failures.append(f"{account} camera stimulus is not the scheduled 512-unit yaw-only turn")
                previous = {"camera_sequence": event["sequence"], "yaw": event["new_yaw"]}
                previous_accepted = event["accepted_ns"]
        pending = {account: 0 for account in targets}
        witnesses: dict[tuple[str, int], str] = {}
        witnessed: set[tuple[str, int]] = set()
        max_age = 0

        def check_age(time: int) -> None:
            nonlocal max_age
            max_age = max(max_age, *(time - image["produced_ns"] for image in latest.values()))

        check_age(start)
        previous_time = start - 1
        for raw in _array(root["presentations"], "F.presentations"):
            presentation = _mapping(raw, "presentation")
            _fields(presentation, {"presented_ns", "images"}, "presentation")
            time = _integer(presentation["presented_ns"], "presentation.presented_ns")
            if not previous_time < time < end or time < start:
                raise InvalidEvidence("presentations are unordered or outside the half-open window")
            previous_time = time
            check_age(time)  # The old delivered image ages linearly until replacement.
            for account, events in changes.items():
                while pending[account] < len(events) and events[pending[account]]["accepted_ns"] <= time:
                    event = events[pending[account]]
                    witnesses[(account, event["sequence"])] = latest[account]["content_witness"]
                    pending[account] += 1
            bin_index = (time - start) // NS
            presentation_bins[bin_index] += 1
            seen: set[str] = set()
            for raw_image in _array(presentation["images"], "presentation.images"):
                image = _image(raw_image, time, "delivered image")
                account = image["account"]
                if account not in targets or account in seen:
                    raise InvalidEvidence("presentation has duplicate or out-of-lane source provenance")
                seen.add(account)
                old = latest[account]
                if image["sequence"] < old["sequence"] or image["produced_ns"] < old["produced_ns"]:
                    failures.append(f"{account} repeated an old texture sequence")
                elif image["sequence"] == old["sequence"]:
                    if image != old:
                        raise InvalidEvidence("one source image sequence has inconsistent provenance")
                else:
                    if image["produced_ns"] <= old["produced_ns"]:
                        failures.append(f"{account} fresh sequence has no new client production")
                    else:
                        fresh_bins[account][bin_index] += 1
                camera = image["camera_sequence"]
                if camera != initial[account]["camera_sequence"]:
                    event = next((event for event in changes[account]
                                  if event["sequence"] == camera), None)
                    if event is None or event["accepted_ns"] > image["produced_ns"]:
                        raise InvalidEvidence("image camera sequence lacks prior client acceptance")
                    if image["yaw"] != event["new_yaw"] or image["pitch"] != event["new_pitch"]:
                        failures.append(f"{account} delivered camera state does not match acceptance")
                    elif (time - event["accepted_ns"] <= age_limit
                          and image["content_witness"] != witnesses.get((account, camera))):
                        witnessed.add((account, camera))
                latest[account] = image
            check_age(time)
        check_age(end)
        if max_age > age_limit:
            failures.append(f"delivered image age {max_age} ns exceeds {age_limit} ns")
        for account, bins in fresh_bins.items():
            minimum = 20 if selected else 2
            if any(count < minimum for count in bins):
                failures.append(f"{account} fresh image cadence falls below {minimum} in a fixed bin")
            for event in changes[account]:
                if (account, event["sequence"]) not in witnessed:
                    failures.append(f"{account} camera sequence {event['sequence']} lacks a timely rendered-content witness")
        if not selected and any(count < 20 for count in presentation_bins):
            failures.append("panel presentation cadence falls below 20 in a fixed bin")
        return {"lane": root["lane"], "status": "FAIL" if failures else "PASS",
                "failures": failures, "max_image_age_ns": max_age,
                "fresh_image_bins": fresh_bins, "presentation_bins": presentation_bins}
    except InvalidEvidence as exc:
        return {"lane": observation.get("lane") if isinstance(observation, dict) else None,
                "status": "INVALID", "failures": [], "invalid_reasons": [str(exc)]}


def _validate_refresh(lane: dict[str, Any]) -> None:
    try:
        refresh = _mapping(lane.get("refresh"), "refresh")
        _fields(refresh, {"clock_id", "median_presentation_interval_ns", "mode_query_interval_ns",
                          "mode_query_source", "presentation_source", "presentation_timestamps_ns"}, "refresh")
        if refresh["clock_id"] != lane.get("clock_id"):
            raise InvalidEvidence("display presentation clock does not match F")
        for field in ("mode_query_source", "presentation_source"):
            _string(refresh[field], f"refresh.{field}")
        for field in ("median_presentation_interval_ns", "mode_query_interval_ns"):
            value = (_number(refresh[field], f"refresh.{field}") if field == "median_presentation_interval_ns"
                     else _integer(refresh[field], f"refresh.{field}"))
            if not 16_600_000 <= value <= 16_800_000:
                raise InvalidEvidence(f"refresh.{field} is outside [16600000, 16800000] ns")
        times = _array(refresh["presentation_timestamps_ns"], "refresh.presentation_timestamps_ns")
        for time in times:
            _integer(time, "display presentation timestamp")
        start = _integer(lane.get("window_start_ns"), "F.window_start_ns")
        end = _integer(lane.get("window_end_ns"), "F.window_end_ns", minimum=1)
        if (len(times) < 2 or any(b <= a for a, b in zip(times, times[1:]))
                or times[0] > start or times[-1] < end):
            raise InvalidEvidence("display presentation timestamps do not cover the observation")
        median = statistics.median(b - a for a, b in zip(times, times[1:]))
        if median != refresh["median_presentation_interval_ns"]:
            raise InvalidEvidence("declared refresh median differs from display presentation intervals")
    except InvalidEvidence as exc:
        raise InvalidRefresh(str(exc)) from exc


def _callback_cost(lane: dict[str, Any]) -> tuple[int, list[str]]:
    callbacks = _mapping(lane.get("callbacks"), "callbacks")
    _fields(callbacks, {"all_callback_ms", "presenting_callback_ms",
                        "nonpresenting_callback_count", "callback_gap_max_ns"}, "callbacks")
    histograms = []
    for field in ("all_callback_ms", "presenting_callback_ms"):
        histogram = _array(callbacks[field], f"callbacks.{field}")
        if len(histogram) != 251:
            raise InvalidEvidence("callback histograms require all 251 ceiling buckets")
        for count in histogram:
            _integer(count, "callback bucket count")
        histograms.append(histogram)
    all_ms, presenting = histograms
    count = sum(presenting)
    nonpresenting = _integer(callbacks["nonpresenting_callback_count"], "nonpresenting_callback_count")
    max_gap = _integer(callbacks["callback_gap_max_ns"], "callback_gap_max_ns")
    if (not count or count != len(lane["presentations"])
            or sum(all_ms) != count + nonpresenting):
        raise InvalidEvidence("missing presenting samples or inconsistent callback/presentation counts")
    cumulative = 0
    target = (95 * count + 99) // 100
    p95 = 250
    for bucket, frequency in enumerate(presenting):
        cumulative += frequency
        if cumulative >= target:
            p95 = bucket
            break
    violations = []
    if all_ms[250]:
        violations.append(f"{lane['lane']} has bucket-250 observations across all callbacks")
    if max_gap >= 5 * NS:
        violations.append(f"{lane['lane']} callback gap reached five seconds")
    return p95, violations


def _headed_frames(repeat: dict[str, Any], budget_id: str) -> tuple[list[dict[str, Any]], int | None, list[str]]:
    lanes = _array(repeat.get("frame_lanes"), "frame_lanes")
    expected = ["F-selected", "F-rotating"] if budget_id == "B-FRAME" else ["F-selected"]
    if any(not isinstance(lane, dict) for lane in lanes) or [lane.get("lane") for lane in lanes] != expected:
        raise InvalidEvidence(f"{budget_id} requires exactly {expected}")
    for lane in lanes:
        _validate_refresh(lane)
    results, costs, guards = [], [], []
    for lane in lanes:
        result = score_frame_oracle(lane)
        results.append(result)
        if result["status"] == "INVALID":
            continue
        if budget_id == "B-FRAME":
            cost, violations = _callback_cost(lane)
            costs.append(cost)
            guards.extend(violations)
            count = sum(lane["callbacks"]["presenting_callback_ms"])
            skipped = lane["callbacks"]["nonpresenting_callback_count"]
            result["callbacks"] = {
                "presenting_callback_ms_p95": cost,
                "presenting_callback_count": count,
                "nonpresenting_callback_count": skipped,
                "nonpresenting_callbacks_per_observation_second": skipped * NS / (
                    lane["window_end_ns"] - lane["window_start_ns"]),
            }
        seconds = 30 if budget_id == "B-FRAME" else 60
        if (lane["window_end_ns"] - lane["window_start_ns"] != seconds * NS
                or lane["window_start_ns"] < repeat["started_monotonic_ns"]
                or lane["window_end_ns"] > repeat["finished_monotonic_ns"]):
            raise InvalidEvidence("F window does not match the required timed phase")
        headed = repeat["identity"]["headed"]
        if any(lane["manifest"][key] != headed[key] for key in ("display_id", "backend")):
            raise InvalidEvidence("F display/backend differs from the reference")
        census = repeat["identity"]["engine"]["account_census"]["samples"][0]["accounts"]
        if {bot["account"] for bot in lane["bots"]} != set(census):
            raise InvalidEvidence("F bots differ from the measured engine accounts")
        if budget_id == "B-CPU-HEADED":
            work = _mapping(repeat.get("work"), "work")
            _fields(work, {"window_start_ns", "window_end_ns", "clock_id"}, "headed W")
            if (work["window_start_ns"] != repeat["started_monotonic_ns"]
                    or work["window_end_ns"] != repeat["finished_monotonic_ns"]
                    or lane["window_start_ns"] != work["window_start_ns"]
                    or lane["window_end_ns"] != work["window_end_ns"]
                    or work["clock_id"] != lane["clock_id"]):
                raise InvalidEvidence("W and F-selected must cover the same resource interval and clock")
    cost = max(costs) if len(costs) == len(lanes) else None
    return results, cost, guards


def _validate_startup(repeat: dict[str, Any], budget_id: str) -> None:
    startup = _mapping(repeat.get("startup"), "startup")
    _fields(startup, {"ingame_scene2", "stable_readiness_qualified", "milestone_attributed", "cache_state", "warm_marker_verified"}, "startup")
    for field in ("ingame_scene2", "stable_readiness_qualified", "milestone_attributed", "warm_marker_verified"):
        _boolean(startup[field], f"startup.{field}")
    if not startup["ingame_scene2"] or not startup["stable_readiness_qualified"] or not startup["milestone_attributed"]:
        raise InvalidEvidence("startup readiness lacks attributed ingame/scene2 and stable-qualification evidence")
    expected_cache = "warm" if budget_id == "B-START-WARM" else "cold"
    if startup["cache_state"] != expected_cache:
        raise InvalidEvidence(f"{budget_id} requires cache_state={expected_cache}")
    if expected_cache == "warm" and not startup["warm_marker_verified"]:
        raise InvalidEvidence("warm startup cache marker is missing")


def _repeat_cost(repeat: dict[str, Any], budget_id: str, n: int) -> float:
    cost = _mapping(repeat["cost"], "cost")
    if budget_id in {"B-MEM-IDLE", "B-MEM-WORK"}:
        _fields(cost, {"process_rss_median_bytes", "process_rss_peak_bytes", "memory_limit_kill_count", "idle_cpu_ms_per_bot_per_wall_second"}, "cost")
        median = _integer(cost["process_rss_median_bytes"], "cost.process_rss_median_bytes")
        _integer(cost["process_rss_peak_bytes"], "cost.process_rss_peak_bytes")
        if _integer(cost["memory_limit_kill_count"], "cost.memory_limit_kill_count") > 0:
            raise InvalidEvidence("product memory limit killed a process during the measurement")
        _number(cost["idle_cpu_ms_per_bot_per_wall_second"], "cost.idle_cpu_ms_per_bot_per_wall_second")
        return median / n
    if budget_id in {"B-CPU-WORK", "B-CPU-HEADED"}:
        _fields(cost, {"process_cpu_seconds_per_wall_second_per_bot", "idle_cpu_ms_per_bot_per_wall_second"}, "cost")
        seconds = _number(cost["process_cpu_seconds_per_wall_second_per_bot"], "cost.process_cpu_seconds_per_wall_second_per_bot")
        _number(cost["idle_cpu_ms_per_bot_per_wall_second"], "cost.idle_cpu_ms_per_bot_per_wall_second")
        return seconds * (n if budget_id == "B-CPU-HEADED" else 1000.0)
    if budget_id in STARTUP_BUDGETS:
        _fields(cost, {"qualification_elapsed_seconds"}, "cost")
        return _number(cost["qualification_elapsed_seconds"], "cost.qualification_elapsed_seconds")
    raise InvalidEvidence(f"unsupported budget id {budget_id}")


def _validate_repeat(
    repeat: dict[str, Any], budget_id: str, n: int
) -> tuple[float | None, dict[str, Any] | None, list[dict[str, Any]], list[str]]:
    if repeat["budget_id"] != budget_id:
        raise InvalidEvidence("repeat budget id does not match the series")
    if repeat["n"] != BUDGETS[budget_id]["population"] or repeat["n"] != n:
        raise InvalidEvidence(f"{budget_id} requires N={BUDGETS[budget_id]['population']}")
    _validate_identity(repeat, n)
    _validate_effective_limits(repeat, n)
    _validate_storage(repeat, cold=budget_id == "B-START-COLD")
    work_result: dict[str, Any] | None = None
    if budget_id in WORKING_BUDGETS:
        if "work" not in repeat:
            raise InvalidEvidence("working repeat has no W work-oracle evidence")
        work_result = score_work_oracle(repeat["work"], expected_population=n)
    elif budget_id in IDLE_BUDGETS:
        if "work" not in repeat:
            raise InvalidEvidence("idle repeat has no tick-order and emission evidence")
        work_result = _score_idle_work(repeat["work"], expected_population=n)
    elif budget_id in STARTUP_BUDGETS:
        _validate_startup(repeat, budget_id)
    frames, frame_cost, guards = _headed_frames(repeat, budget_id) if budget_id in HEADED_BUDGETS else ([], None, [])
    scalar = frame_cost if budget_id == "B-FRAME" else _repeat_cost(repeat, budget_id, n)
    return scalar, work_result, frames, guards


def check_series(series: Any, *, mode: str = "report-only") -> dict[str, Any]:
    """Check a three-repeat series. Report-only never gates on budget excess."""
    try:
        root = _mapping(series, "series")
        _fields(root, {"schema", "release", "budget_id", "n", "repeats"}, "series")
        if root["schema"] != SERIES_SCHEMA:
            raise InvalidEvidence(f"series.schema must be {SERIES_SCHEMA}")
        release = _string(root["release"], "series.release")
        _integer(root["n"], "series.n", minimum=1)
        release_version = _release_tuple(release)
        if mode not in {"report-only", "gate"}:
            raise InvalidEvidence("mode must be report-only or gate")
        if mode == "gate" and release_version < (0, 3, 1):
            raise InvalidEvidence("performance budgets are report-only before release 0.3.1")
        repeats = root["repeats"]
        aggregated = aggregate_repeats(repeats)
        if root["budget_id"] != aggregated["budget_id"]:
            raise InvalidEvidence("series budget_id does not match its repeats")
        if root["release"] != aggregated["release"] or root["n"] != aggregated["n"]:
            raise InvalidEvidence("series release or population does not match its repeats")
        budget_id = aggregated["budget_id"]
        n = aggregated["n"]
        limit = BUDGETS[budget_id]
        scalars: list[float] = []
        repeat_rows: list[dict[str, Any]] = []
        invalid_reasons: list[str] = []
        work_results: list[dict[str, Any]] = []
        frame_results: list[dict[str, Any]] = []
        frame_guards: list[str] = []
        invalid_refresh = False
        for repeat in aggregated["repeats"]:
            try:
                scalar, work_result, frames, guards = _validate_repeat(repeat, budget_id, n)
                frame_guards.extend(guards)
                if frames:
                    frame_results.append({"repeat_index": repeat["repeat_index"], "lanes": frames})
                if scalar is not None:
                    scalars.append(scalar)
                repeat_status = "VALID"
                if work_result is not None:
                    work_results.append({"repeat_index": repeat["repeat_index"], **work_result})
                    if work_result["status"] != "PASS":
                        repeat_status = "INVALID"
                        invalid_reasons.append(
                            f"repeat {repeat['repeat_index']} work oracle is {work_result['status']}"
                        )
                if any(frame["status"] != "PASS" for frame in frames):
                    repeat_status = "INVALID"
                    invalid_reasons.append(f"repeat {repeat['repeat_index']} delivered-frame oracle did not pass")
                if guards and repeat_status == "VALID":
                    repeat_status = "BUDGET_EXCEEDED"
                repeat_rows.append({"repeat_index": repeat["repeat_index"], "status": repeat_status,
                                    **({"cost": scalar} if scalar is not None else {})})
            except InvalidEvidence as exc:
                invalid_refresh |= isinstance(exc, InvalidRefresh)
                invalid_reasons.append(f"repeat {repeat['repeat_index']}: {exc}")
                repeat_rows.append({"repeat_index": repeat["repeat_index"],
                                    "status": "INVALID_REFRESH" if isinstance(exc, InvalidRefresh) else "INVALID",
                                    "reason": str(exc)})
        if invalid_reasons or len(scalars) != 3:
            status = "INVALID_REFRESH" if invalid_refresh else "INVALID"
            median = None
        else:
            median = statistics.median(scalars)
            if limit["kind"] == "rss":
                within = median <= limit["limit_per_bot"]
                cost_unit = "bytes_per_bot"
                threshold: float | int = limit["limit_per_bot"]
            elif limit["kind"] == "cpu":
                within = median <= limit["limit_ms_per_bot"]
                cost_unit = "cpu_ms_per_bot_per_wall_second"
                threshold = limit["limit_ms_per_bot"]
            elif limit["kind"] == "headed_cpu":
                threshold = 2 if aggregated["repeats"][0]["identity"]["reference_id"] == "REF-GPU-4C8G" else 1
                within = median <= threshold
                cost_unit = "process_cores"
            elif limit["kind"] == "frame":
                threshold = limit["limit_ms"]
                within = median <= threshold and not frame_guards
                cost_unit = "presenting_callback_ms_p95"
            else:
                within = median <= limit["limit_seconds"]
                cost_unit = "seconds_to_stable_readiness"
                threshold = limit["limit_seconds"]
            status = "WITHIN_BUDGET" if within else "BUDGET_EXCEEDED"
        result = {
            "schema": RESULT_SCHEMA,
            "release": release,
            "mode": mode,
            "configuration_id": aggregated["repeats"][0]["identity"]["reference_id"],
            "budget_id": budget_id,
            "population": n,
            "repeat_count": len(aggregated["repeats"]),
            "status": status,
            "overall": status,
            "limit": threshold if median is not None else None,
            "median_cost": median,
            "cost_unit": cost_unit if median is not None else None,
            "repeat_rows": repeat_rows,
            "work_oracle": work_results,
            "frame_oracle": frame_results,
            "frame_guards": frame_guards,
            "reasons": invalid_reasons,
        }
        result["exit_code"] = 2 if status in {"INVALID", "INVALID_REFRESH"} else 1 if status == "BUDGET_EXCEEDED" and mode == "gate" else 0
        return result
    except InvalidEvidence as exc:
        return {
            "schema": RESULT_SCHEMA,
            "mode": mode,
            "status": "INVALID",
            "overall": "INVALID",
            "repeat_count": 0,
            "median_cost": None,
            "reasons": [str(exc)],
            "exit_code": 2,
        }


def _artifact(evidence: dict[str, Any], name: str) -> dict[str, Any] | None:
    artifacts = evidence.get("artifacts")
    if not isinstance(artifacts, dict):
        return None
    row = artifacts.get(name)
    if not isinstance(row, dict) or row.get("present") is not True or row.get("valid") is not True:
        return None
    return row


def _artifact_value(evidence: dict[str, Any], name: str) -> dict[str, Any] | None:
    row = _artifact(evidence, name)
    value = row.get("value") if row else None
    return value if isinstance(value, dict) else None


def _consumer(state: str, missing: list[str] | None = None, *, decision: str | None = None) -> dict[str, Any]:
    result: dict[str, Any] = {
        "prerequisite_state": state,
        "missing_artifacts": sorted(set(missing or [])),
    }
    if decision is not None:
        result["decision"] = decision
    return result


def _ready_test_artifact(evidence: dict[str, Any], name: str) -> bool:
    value = _artifact_value(evidence, name)
    return value is not None and value.get("status") == "PASS"


def _ready_gate_artifact(evidence: dict[str, Any], name: str) -> bool:
    value = _artifact_value(evidence, name)
    return value is not None and value.get("status") in {"PASS", "READY", "VALID"}


def _pt6_readiness(evidence: dict[str, Any]) -> dict[str, Any]:
    artifact = _artifact_value(evidence, "entity_getters.json")
    if artifact is None:
        return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json"])
    catalog = artifact.get("catalog_scripts")
    observations = artifact.get("observations")
    if not isinstance(catalog, list) or not catalog or not isinstance(observations, list):
        return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json:catalog_scripts/observations"])
    rows: dict[str, list[dict[str, Any]]] = {}
    required = {"script", "bot", "getter_family", "count", "posted_generation", "consumed_game_tick", "coverage_complete"}
    for raw in observations:
        if not isinstance(raw, dict) or not required <= raw.keys():
            return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json:named_observation_fields"])
        rows.setdefault(str(raw["script"]), []).append(raw)
    missing = []
    for script in catalog:
        if not isinstance(script, str) or script not in rows:
            missing.append(f"entity_getters.json:{script}")
            continue
        for row in rows[script]:
            if (
                not isinstance(row["bot"], str)
                or not isinstance(row["getter_family"], str)
                or type(row["count"]) is not int
                or row["count"] < 0
                or type(row["posted_generation"]) is not int
                or row["posted_generation"] < 1
                or type(row["consumed_game_tick"]) is not int
                or row["consumed_game_tick"] < 1
                or row["coverage_complete"] is not True
            ):
                missing.append(f"entity_getters.json:{script}:incomplete-observation")
    if missing:
        return _consumer("BLOCKED_MEASUREMENT", missing)
    if type(artifact.get("positive_residual_opportunity")) is not bool:
        return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json:positive_residual_opportunity"])
    if not artifact["positive_residual_opportunity"]:
        return _consumer("DORMANT", decision="NO_POSITIVE_RESIDUAL_OPPORTUNITY")
    return _consumer("READY", decision="RANKING_DECIDABLE")


def _owner_rows_ready(artifact: dict[str, Any]) -> tuple[bool, list[str]]:
    populations = artifact.get("populations")
    if not isinstance(populations, list):
        return False, ["idle_owners.json:populations"]
    by_n: dict[int, dict[str, Any]] = {}
    for row in populations:
        if isinstance(row, dict) and type(row.get("n")) is int:
            by_n[row["n"]] = row
    missing: list[str] = []
    revisions: set[tuple[Any, Any]] = set()
    for population in (1, 10):
        row = by_n.get(population)
        if row is None:
            missing.append(f"idle_owners.json:N={population}")
            continue
        if row.get("valid_idle_ticks") is not True:
            missing.append(f"idle_owners.json:N={population}:invalid-idle-ticks")
        revision = row.get("product_revision")
        pack = row.get("pack_revision")
        if not isinstance(revision, str) or not revision or not isinstance(pack, str) or not pack:
            missing.append(f"idle_owners.json:N={population}:revision-pack")
        else:
            revisions.add((revision, pack))
        owners = row.get("owners")
        if not isinstance(owners, list) or not owners:
            missing.append(f"idle_owners.json:N={population}:owners")
            continue
        for owner in owners:
            if (
                not isinstance(owner, dict)
                or not isinstance(owner.get("owner"), str)
                or not owner["owner"]
                or type(owner.get("retained_rust_bytes")) is not int
                or owner["retained_rust_bytes"] < 0
                or owner.get("snapshot_owner") is not True
            ):
                missing.append(f"idle_owners.json:N={population}:named-snapshot-owner")
                break
    if len(revisions) != 1:
        missing.append("idle_owners.json:matching-product-pack-revisions")
    return not missing, missing


def _pt9_readiness(evidence: dict[str, Any]) -> dict[str, Any]:
    rows = evidence.get("reference_rows")
    if not isinstance(rows, dict):
        return _consumer("BLOCKED_MEASUREMENT", ["B-START-WARM", "B-START-COLD"])
    selected: list[dict[str, Any]] = []
    missing: list[str] = []
    for budget in ("B-START-WARM", "B-START-COLD"):
        row = rows.get(budget)
        if (
            not isinstance(row, dict)
            or row.get("status") not in {"WITHIN_BUDGET", "BUDGET_EXCEEDED"}
            or row.get("reference_id") != REFERENCE_ID
            or type(row.get("repeat_count")) is not int
            or row["repeat_count"] != 3
            or row.get("readiness_attributed") is not True
        ):
            missing.append(budget)
        else:
            selected.append(row)
    if missing or len(selected) != 2:
        return _consumer("BLOCKED_MEASUREMENT", missing)
    if any(row["status"] == "BUDGET_EXCEEDED" for row in selected):
        return _consumer("READY", decision="INVESTIGATE")
    return _consumer("DORMANT", decision="BOTH_STARTUP_ROWS_WITHIN_BUDGET")


def emit_readiness(raw_evidence: Any) -> dict[str, Any]:
    """Emit exact PT1a prerequisites; absent evidence remains blocked."""
    evidence = _mapping(raw_evidence, "readiness evidence")
    consumers: dict[str, dict[str, Any]] = {}
    missing_pt1b = []
    for name in ("harness_schema.json", "three_repeat_runner", "w_negative_tests"):
        artifact = _artifact(evidence, name)
        if artifact is None:
            missing_pt1b.append(name)
        elif name == "w_negative_tests" and not _ready_test_artifact(evidence, name):
            missing_pt1b.append(f"{name}:tests-not-passed")
    consumers["PT1b"] = _consumer("BLOCKED_MEASUREMENT", missing_pt1b) if missing_pt1b else _consumer("READY", decision="HARNESS_TESTS_PASS")

    common_missing = []
    for name in ("harness_schema.json", "accounting_hooks"):
        if _artifact(evidence, name) is None:
            common_missing.append(name)
    consumers["PT2"] = _consumer("BLOCKED_MEASUREMENT", common_missing) if common_missing else _consumer("READY", decision="ACCOUNTING_HOOKS_READY")

    pt3_missing = list(common_missing)
    if _artifact(evidence, "v21-2") is None:
        pt3_missing.append("V21-2")
    consumers["PT3"] = _consumer("BLOCKED_MEASUREMENT", pt3_missing) if pt3_missing else _consumer("READY", decision="ACCOUNTING_HOOKS_AND_V21-2_READY")

    consumers["PT6"] = _pt6_readiness(evidence)

    idle_artifact = _artifact_value(evidence, "idle_owners.json")
    owner_rows_valid, owner_missing = _owner_rows_ready(idle_artifact) if idle_artifact is not None else (False, ["idle_owners.json"])
    pt8a_missing = list(owner_missing)
    if not _ready_gate_artifact(evidence, "r1_settled"):
        pt8a_missing.append("R1_SETTLED")
    consumers["PT8a"] = _consumer("BLOCKED_MEASUREMENT", pt8a_missing) if not owner_rows_valid or pt8a_missing else _consumer("READY", decision="N1_N10_OWNER_SLOPES_READY")
    attach_missing = []
    if idle_artifact is None:
        attach_missing.append("idle_owners.json")
    else:
        if not owner_rows_valid:
            attach_missing.extend(owner_missing)
        ownership = idle_artifact.get("ownership_observations")
        if not isinstance(ownership, dict) or ownership.get("headless_complete") is not True or ownership.get("render_attach_complete") is not True:
            attach_missing.append("idle_owners.json:headless-and-render-attach-ownership")
    if not _ready_gate_artifact(evidence, "r2d_readiness"):
        attach_missing.append("R2d_READINESS")
    consumers["PT8b"] = _consumer("BLOCKED_MEASUREMENT", attach_missing) if attach_missing else _consumer("READY", decision="OWNER_AND_ATTACH_OBSERVATIONS_READY")

    consumers["PT9"] = _pt9_readiness(evidence)
    return {"schema": READINESS_SCHEMA, "consumers": consumers}


def _load_json(path: str | Path) -> Any:
    with Path(path).open("r", encoding="utf-8") as stream:
        return json.load(stream)


def _dump_json(value: Any, stream: Any) -> None:
    json.dump(value, stream, indent=2, sort_keys=True, allow_nan=False)
    stream.write("\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    aggregate_parser = commands.add_parser("aggregate", help="combine exactly three sequential repeat receipts")
    aggregate_parser.add_argument("repeats", nargs=3, metavar="REPEAT.json")
    aggregate_parser.add_argument("--output", "-o", required=True, help="write versioned series JSON")
    check_parser = commands.add_parser("check", help="check a three-repeat series")
    check_parser.add_argument("series", metavar="SERIES.json")
    check_parser.add_argument("--mode", choices=("report-only", "gate"), default="report-only")
    readiness_parser = commands.add_parser("readiness", help="emit PT1b/PT2/PT3/PT6/PT8a/PT8b/PT9 readiness")
    readiness_parser.add_argument("evidence", metavar="READINESS.json")
    args = parser.parse_args(argv)
    try:
        if args.command == "aggregate":
            repeats = [_load_json(path) for path in args.repeats]
            series = aggregate_repeats(repeats)
            with Path(args.output).open("w", encoding="utf-8") as stream:
                _dump_json(series, stream)
            _dump_json(series, sys.stdout)
            return 0
        if args.command == "check":
            result = check_series(_load_json(args.series), mode=args.mode)
            _dump_json(result, sys.stdout)
            return result["exit_code"]
        readiness = emit_readiness(_load_json(args.evidence))
        _dump_json(readiness, sys.stdout)
        return 0
    except (OSError, json.JSONDecodeError, InvalidEvidence) as exc:
        _dump_json(
            {
                "schema": RESULT_SCHEMA,
                "status": "INVALID",
                "overall": "INVALID",
                "reasons": [str(exc)],
                "exit_code": 2,
            },
            sys.stdout,
        )
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
