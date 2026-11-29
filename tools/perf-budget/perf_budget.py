#!/usr/bin/env python3
"""Validate versioned headless performance receipts without running a product."""

from __future__ import annotations

import argparse
import copy
import json
import math
import statistics
import sys
from pathlib import Path
from typing import Any

REPEAT_SCHEMA = "274bot-perf-repeat-v1"
SERIES_SCHEMA = "274bot-perf-series-v1"
RESULT_SCHEMA = "274bot-perf-result-v1"
READINESS_SCHEMA = "274bot-perf-readiness-v1"
W_OBSERVATION_SCHEMA = "274bot-w-observation-v1"
MIB = 1024 * 1024
GIB = 1024 * MIB

BUDGETS: dict[str, dict[str, Any]] = {
    "B-MEM-IDLE": {"population": 10, "kind": "rss", "limit_per_bot": 32 * MIB},
    "B-MEM-WORK": {"population": 10, "kind": "rss", "limit_per_bot": 64 * MIB},
    "B-START-WARM": {"population": 1, "kind": "startup", "limit_seconds": 5.0},
    "B-START-COLD": {"population": 1, "kind": "startup", "limit_seconds": 10.0},
    "B-CPU-WORK": {"population": 10, "kind": "cpu", "limit_ms_per_bot": 100.0},
}
WORKING_BUDGETS = {"B-MEM-WORK", "B-CPU-WORK"}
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
    return (
        identity.get("reference_id"),
        identity.get("reference_kind"),
        identity.get("storage_identity"),
        product.get("physical_host_id"),
        engine.get("physical_host_id"),
        engine.get("revision"),
        engine.get("network_path"),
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
    if reference != REFERENCE_ID:
        raise InvalidEvidence(f"expected reference {REFERENCE_ID}, got {reference}")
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
    _int_list(engine["cpuset_cpus"], "identity.engine.cpuset_cpus")
    _string(engine["cpu_max"], "identity.engine.cpu_max")
    _integer(engine["memory_max_bytes"], "identity.engine.memory_max_bytes", minimum=1)
    _integer(engine["memory_swap_max_bytes"], "identity.engine.memory_swap_max_bytes")
    if engine["network_path"] != "direct_lan":
        raise InvalidEvidence("engine network path is not the required direct LAN")
    _string(engine["revision"], "identity.engine.revision")
    if _integer(engine["active_accounts"], "identity.engine.active_accounts") != n:
        raise InvalidEvidence("engine account census does not match the measured population")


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
    _fields(limits, {"kernel", "product_cgroup"}, "effective_limits")
    kernel = _mapping(limits["kernel"], "effective_limits.kernel")
    _fields(
        kernel,
        {
            "online_cpus",
            "proc_cpuinfo_count",
            "nproc",
            "affinity_cpus",
            "physical_memory_bytes",
            "mem_total_bytes",
            "kernel_reserved_bytes",
            "swap_total_bytes",
            "runtime_parallelism",
        },
        "effective_limits.kernel",
    )
    online = _int_list(kernel["online_cpus"], "effective_limits.kernel.online_cpus")
    affinity = _int_list(kernel["affinity_cpus"], "effective_limits.kernel.affinity_cpus")
    if len(online) != REFERENCE_CPUS or sorted(online) != sorted(affinity):
        raise InvalidEvidence("kernel-visible CPUs or process affinity do not match REF-LX-2C4G")
    if _integer(kernel["proc_cpuinfo_count"], "effective_limits.kernel.proc_cpuinfo_count") != REFERENCE_CPUS:
        raise InvalidEvidence("/proc/cpuinfo CPU count does not match REF-LX-2C4G")
    if _integer(kernel["nproc"], "effective_limits.kernel.nproc") != REFERENCE_CPUS:
        raise InvalidEvidence("nproc does not match REF-LX-2C4G")
    physical = _integer(kernel["physical_memory_bytes"], "effective_limits.kernel.physical_memory_bytes")
    total = _integer(kernel["mem_total_bytes"], "effective_limits.kernel.mem_total_bytes")
    reserved = _integer(kernel["kernel_reserved_bytes"], "effective_limits.kernel.kernel_reserved_bytes")
    if physical != REFERENCE_PHYSICAL_BYTES or total + reserved != physical:
        raise InvalidEvidence("kernel memory visibility does not reconcile with the declared 4-GiB guest")
    if _integer(kernel["swap_total_bytes"], "effective_limits.kernel.swap_total_bytes") != 0:
        raise InvalidEvidence("REF-LX-2C4G must have no kernel-visible swap")
    runtime = _mapping(kernel["runtime_parallelism"], "effective_limits.kernel.runtime_parallelism")
    _fields(runtime, {"product_available_parallelism", "v8_thread_pool_size", "worker_pool_size"}, "runtime_parallelism")
    for field, value in runtime.items():
        if _integer(value, f"runtime_parallelism.{field}", minimum=1) > REFERENCE_CPUS:
            raise InvalidEvidence(f"{field} exceeds the two-CPU reference")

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
    if len(expected_cpuset) != REFERENCE_CPUS:
        raise InvalidEvidence("effective cpuset does not expose exactly two CPUs")
    expected_memory = min(memory_limits)
    expected_swap = min(swap_limits)
    if _integer(effective["memory_max_bytes"], "product_cgroup.effective.memory_max_bytes") != expected_memory:
        raise InvalidEvidence("effective memory.max does not match cgroup ancestors")
    if expected_memory != PRODUCT_MEMORY_BYTES:
        raise InvalidEvidence("effective product memory.max is not 3 GiB")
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
    if _integer(cpu_probe["observed_parallelism"], "cpu_probe.observed_parallelism", minimum=1) != REFERENCE_CPUS:
        raise InvalidEvidence("CPU saturation did not observe the two-CPU effective limit")
    if _integer(cpu_probe["effective_cpus"], "cpu_probe.effective_cpus", minimum=1) != REFERENCE_CPUS:
        raise InvalidEvidence("CPU probe's effective capacity is not two CPUs")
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
    if storage["class"] != "physical_slow_hdd":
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
        {"emit_seq", "recv_seq", "consume_seq", "last_window_consumed"},
        f"{label}.closing_emission",
    )
    for field in ("emit_seq", "recv_seq", "consume_seq"):
        _integer(closing[field], f"{label}.closing_emission.{field}", minimum=1)
    if closing["emit_seq"] != last_tick["emit_seq"] + 1:
        raise InvalidEvidence(f"{label} lacks the post-close settlement emission")
    if closing["recv_seq"] != closing["emit_seq"]:
        raise InvalidEvidence(f"{label} closing emission has no receive correspondence")
    if closing["consume_seq"] > closing["emit_seq"]:
        raise InvalidEvidence(f"{label} closing consume sequence exceeds the settlement emission")
    if closing["consume_seq"] < last_tick["emit_seq"]:
        failures.append(f"{label} did not consume every in-window emission before close")
    if not _boolean(closing["last_window_consumed"], f"{label}.closing_emission.last_window_consumed"):
        failures.append(f"{label} final in-window emission was not consumed before settlement")
    if closing["emit_seq"] - closing["consume_seq"] >= 2:
        failures.append(f"{label} closing emission ingest lag reached two ticks")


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
            events = _attempt_events(bot, label)
            by_tick: dict[int, list[dict[str, Any]]] = {}
            for event in events:
                by_tick.setdefault(event["engine_tick"], []).append(event)
            tick_by_engine = {tick["engine_tick"]: tick for tick in ticks}
            valid_attempts: list[dict[str, Any]] = []
            for event in events:
                if (
                    event["account"] == account
                    and event["target_id"] in ALLOWED_GUARDS
                    and event["message"] == ATTEMPT_MESSAGE
                    and event["message_source"] == ATTEMPT_SOURCE
                    and event["engine_tick"] in tick_by_engine
                    and event["target_id"] == tick_by_engine[event["engine_tick"]]["guard_id"]
                ):
                    valid_attempts.append(event)
            valid_by_tick: dict[int, list[dict[str, Any]]] = {}
            for event in valid_attempts:
                valid_by_tick.setdefault(event["engine_tick"], []).append(event)
            support: set[int] = set()
            due_ticks: list[int] = []
            prior_bank_state: str | None = None
            prior_food: int | None = None
            bank_active = False
            previous_tile: list[int] | None = None
            previous_target: str | None = None
            last_eat_until: int | None = None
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
                if tick["action"] not in {"none", "eat", "bank", "move"}:
                    raise InvalidEvidence(f"{tick_label}.action is not a named W action")
                if tick["engine_inventory_refusal"] and not tick["bank_excursion_start"]:
                    # A refusal is evidence only for the bank transition it opened.
                    failures.append(f"{tick_label} inventory refusal did not open a bank exception")
                action = tick["action"]
                if action == "eat":
                    threshold = tick["eat_threshold"]["returned_hp"]
                    if tick["hp"] > threshold or tick["food_count_before"] < 1:
                        failures.append(f"{tick_label} eat was not justified by captured HP threshold and food")
                    if not tick["consumption_accepted"]:
                        failures.append(f"{tick_label} claimed eat was not accepted")
                    if tick["food_count"] >= tick["food_count_before"]:
                        failures.append(f"{tick_label} accepted eat did not decrease food inventory")
                    if not tick["consumption_message"] or tick["consumption_message_source"] != CONSUMPTION_SOURCE:
                        failures.append(f"{tick_label} accepted eat lacks its content consumption message")
                    until = tick["eat_delay_until_tick"]
                    if until is None or until < current_tick:
                        raise InvalidEvidence(f"{tick_label} lacks the observed eat-delay engine clock")
                    last_eat_until = until
                    support.add(index)
                elif tick["consumption_accepted"] or tick["consumption_message"] is not None:
                    failures.append(f"{tick_label} reports consumption outside an eat action")

                if tick["eat_delay_until_tick"] is not None and current_tick < tick["eat_delay_until_tick"]:
                    if last_eat_until != tick["eat_delay_until_tick"]:
                        raise InvalidEvidence(f"{tick_label} eat delay has no prior accepted eat")
                    support.add(index)

                if action == "bank":
                    if tick["bank_excursion_start"]:
                        if tick["food_count"] > 3 and not tick["engine_inventory_refusal"]:
                            failures.append(f"{tick_label} bank exception started without food <= 3 or same-tick refusal")
                        bank_active = True
                    elif not bank_active:
                        failures.append(f"{tick_label} bank action has no recorded start condition")
                    if index == 0:
                        raise InvalidEvidence(f"{tick_label} bank progress has no preceding state")
                    progressed = tick["bank_interface_state"] != prior_bank_state
                    if prior_food is not None:
                        progressed = progressed or abs(tick["food_count"] - 22) < abs(prior_food - 22)
                    if not progressed:
                        failures.append(f"{tick_label} bank tick did not change interface or move food toward 22")
                    else:
                        support.add(index)
                elif tick["bank_excursion_start"]:
                    failures.append(f"{tick_label} marks a bank start without a bank action")
                else:
                    bank_active = False

                if action == "move":
                    if tick["guard_in_operable_range"]:
                        failures.append(f"{tick_label} moved while the Guard was in operable range")
                    if index == 0 or previous_tile is None or previous_target is None:
                        raise InvalidEvidence(f"{tick_label} movement has no preceding route state")
                    tile_changed = tick["tile"] != previous_tile
                    target_unchanged = tick["frozen_target_id"] == previous_target and bool(tick["frozen_target_id"])
                    wait_fell = _transport_progress(tick["transport_wait"], tick_label)
                    if tile_changed and target_unchanged:
                        support.add(index)
                    elif wait_fell:
                        support.add(index)
                    else:
                        failures.append(f"{tick_label} move tick changed neither tile on frozen target nor pinned wait")
                elif tick["transport_wait"] is not None:
                    raise InvalidEvidence(f"{tick_label} reports a transport wait outside a move action")
                if not tick["guard_in_operable_range"] and action != "move":
                    failures.append(f"{tick_label} remained out of range without a progressing route or pinned wait")

                if action == "none" and tick["guard_visible"] and tick["guard_in_operable_range"]:
                    if (
                        tick["connected"]
                        and tick["ready"]
                        and tick["run_state"] == "Running"
                        and tick["scene_complete"]
                        and tick["inventory_complete"]
                        and tick["world_members"]
                        and tick["thieving_level"] >= 40
                        and tick["lastcombat_tick"] + 8 <= current_tick
                        and tick["handler_block"] is None
                        and not tick["delayed"]
                        and tick["stunned_until"] <= current_tick
                        and tick["action_delay_until"] <= current_tick
                    ):
                        due_ticks.append(current_tick)
                        eligible_ticks += 1
                previous_tile = tick["tile"]
                previous_target = tick["frozen_target_id"]
                prior_bank_state = tick["bank_interface_state"]
                prior_food = tick["food_count"]

            if eligible_ticks == 0:
                workload_issues.append(f"{account} had no eligible Guard work")
            for due in due_ticks:
                satisfied = any(
                    event["engine_tick"] in (due, due + 1)
                    and event["account"] == account
                    and event["target_id"] == tick_by_engine[due]["guard_id"]
                    for event in valid_attempts
                )
                if not satisfied:
                    failures.append(f"{account} had an eligible due tick {due} without its content-message attempt")

            attempt_counts = [0, 0]
            for event in valid_attempts:
                event_tick_index = next(
                    (index for index, tick in enumerate(ticks) if tick["engine_tick"] == event["engine_tick"]),
                    None,
                )
                if event_tick_index is not None:
                    half_index = 0 if event_tick_index < half_values[0]["emitted_ticks"] else 1
                    attempt_counts[half_index] += 1
            for index, half in enumerate(half_values):
                start = index * half_values[0]["emitted_ticks"]
                end = start + half["emitted_ticks"]
                support_count = sum(1 for tick_index in support if start <= tick_index < end)
                support_by_half[index] += support_count
                useful_ticks = half["emitted_ticks"] - support_count
                minimum = useful_ticks // 12
                if minimum < 1:
                    workload_issues.append(f"{account} half {index + 1} has no content-derived minimum attempt")
                if attempt_counts[index] < minimum:
                    failures.append(
                        f"{account} half {index + 1} has {attempt_counts[index]} attempts, below floor {minimum}"
                    )
                half["support_ticks"] = support_count
                half["minimum_pick_attempts"] = minimum
                half["pick_attempts"] = attempt_counts[index]
            total_attempts += len(valid_attempts)
            bot_results.append(
                {
                    "account": account,
                    "eligible_ticks": eligible_ticks,
                    "attempts": len(valid_attempts),
                    "halves": [
                        {
                            "emitted_ticks": half_values[index]["emitted_ticks"],
                            "support_ticks": half["support_ticks"],
                            "minimum_pick_attempts": half["minimum_pick_attempts"],
                            "pick_attempts": half["pick_attempts"],
                        }
                        for index, half in enumerate(half_values)
                    ],
                }
            )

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
                    "emitted_ticks": half_values[index]["emitted_ticks"],
                    **{key: half[key] for key in ("support_ticks", "minimum_pick_attempts", "pick_attempts")},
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
                run_state = _string(tick["run_state"], f"{tick_label}.run_state")
                if not connected or not ready or run_state != "Running":
                    failures.append(f"{tick_label} disconnected, unready, or stopped while idle was timed")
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
    if budget_id == "B-CPU-WORK":
        _fields(cost, {"process_cpu_seconds_per_wall_second_per_bot", "idle_cpu_ms_per_bot_per_wall_second"}, "cost")
        seconds = _number(cost["process_cpu_seconds_per_wall_second_per_bot"], "cost.process_cpu_seconds_per_wall_second_per_bot")
        _number(cost["idle_cpu_ms_per_bot_per_wall_second"], "cost.idle_cpu_ms_per_bot_per_wall_second")
        return seconds * 1000.0
    if budget_id in STARTUP_BUDGETS:
        _fields(cost, {"qualification_elapsed_seconds"}, "cost")
        return _number(cost["qualification_elapsed_seconds"], "cost.qualification_elapsed_seconds")
    raise InvalidEvidence(f"unsupported budget id {budget_id}")


def _validate_repeat(repeat: dict[str, Any], budget_id: str, n: int) -> tuple[float, dict[str, Any] | None]:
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
    scalar = _repeat_cost(repeat, budget_id, n)
    return scalar, work_result


def check_series(series: Any, *, mode: str = "report-only") -> dict[str, Any]:
    """Check a three-repeat series. Report-only never gates on budget excess."""
    try:
        root = _mapping(series, "series")
        _fields(root, {"schema", "release", "budget_id", "repeats"}, "series")
        if root["schema"] != SERIES_SCHEMA:
            raise InvalidEvidence(f"series.schema must be {SERIES_SCHEMA}")
        release = _string(root["release"], "series.release")
        release_version = _release_tuple(release)
        if mode not in {"report-only", "gate"}:
            raise InvalidEvidence("mode must be report-only or gate")
        if mode == "gate" and release_version < (0, 3, 1):
            raise InvalidEvidence("performance budgets are report-only before release 0.3.1")
        repeats = root["repeats"]
        aggregated = aggregate_repeats(repeats)
        if root["budget_id"] != aggregated["budget_id"]:
            raise InvalidEvidence("series budget_id does not match its repeats")
        budget_id = aggregated["budget_id"]
        n = aggregated["n"]
        limit = BUDGETS[budget_id]
        scalars: list[float] = []
        repeat_rows: list[dict[str, Any]] = []
        invalid_reasons: list[str] = []
        work_results: list[dict[str, Any]] = []
        for repeat in aggregated["repeats"]:
            try:
                scalar, work_result = _validate_repeat(repeat, budget_id, n)
                scalars.append(scalar)
                repeat_status = "VALID"
                if work_result is not None:
                    work_results.append({"repeat_index": repeat["repeat_index"], **work_result})
                    if work_result["status"] != "PASS":
                        repeat_status = "INVALID"
                        invalid_reasons.append(
                            f"repeat {repeat['repeat_index']} work oracle is {work_result['status']}"
                        )
                repeat_rows.append({"repeat_index": repeat["repeat_index"], "status": repeat_status, "cost": scalar})
            except InvalidEvidence as exc:
                invalid_reasons.append(f"repeat {repeat['repeat_index']}: {exc}")
                repeat_rows.append({"repeat_index": repeat["repeat_index"], "status": "INVALID", "reason": str(exc)})
        if invalid_reasons or len(scalars) != 3:
            status = "INVALID"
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
            else:
                within = median <= limit["limit_seconds"]
                cost_unit = "seconds_to_stable_readiness"
                threshold = limit["limit_seconds"]
            status = "WITHIN_BUDGET" if within else "BUDGET_EXCEEDED"
        result = {
            "schema": RESULT_SCHEMA,
            "release": release,
            "mode": mode,
            "configuration_id": REFERENCE_ID,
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
            "reasons": invalid_reasons,
        }
        result["exit_code"] = 2 if status == "INVALID" else 1 if status == "BUDGET_EXCEEDED" and mode == "gate" else 0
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
    if artifact.get("positive_residual_opportunity") is not True:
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
    timing_ready = _ready_gate_artifact(evidence, "router_a2_timing_check") or _ready_gate_artifact(evidence, "pre_floor")
    if not timing_ready:
        common_missing.append("router_a2_timing_check-or-pre_floor")
    consumers["PT2"] = _consumer("BLOCKED_MEASUREMENT", common_missing) if common_missing else _consumer("READY", decision="ACCOUNTING_HOOKS_READY")

    pt3_missing = list(common_missing)
    if _artifact(evidence, "v21-2") is None:
        pt3_missing.append("V21-2")
    consumers["PT3"] = _consumer("BLOCKED_MEASUREMENT", pt3_missing) if pt3_missing else _consumer("READY", decision="ACCOUNTING_HOOKS_AND_V21-2_READY")

    consumers["PT6"] = _pt6_readiness(evidence)

    idle_artifact = _artifact_value(evidence, "idle_owners.json")
    owner_rows_valid, owner_missing = _owner_rows_ready(idle_artifact) if idle_artifact is not None else (False, ["idle_owners.json"])
    if not _ready_gate_artifact(evidence, "r1_settled"):
        owner_missing.append("R1_SETTLED")
    consumers["PT8a"] = _consumer("BLOCKED_MEASUREMENT", owner_missing) if not owner_rows_valid or owner_missing else _consumer("READY", decision="N1_N10_OWNER_SLOPES_READY")

    attach_missing = []
    if idle_artifact is None:
        attach_missing.append("idle_owners.json")
    else:
        if not owner_rows_valid:
            attach_missing.extend(owner_missing)
        ownership = idle_artifact.get("ownership_observations")
        if not isinstance(ownership, dict) or ownership.get("headless_complete") is not True or ownership.get("render_attach_complete") is not True:
            attach_missing.append("idle_owners.json:headless-and-render-attach-ownership")
    if not _ready_gate_artifact(evidence, "r1_settled"):
        attach_missing.append("R1_SETTLED")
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
