"""Effective kernel and cgroup limit validation for receipts."""

from __future__ import annotations

from typing import Any

from .constants import (
    HEADED_REFERENCES,
    PRODUCT_MEMORY_BYTES,
    REFERENCE_CPUS,
    REFERENCE_ID,
    REFERENCE_PHYSICAL_BYTES,
)
from .errors import InvalidEvidence
from .fields import _boolean, _fields, _int_list, _integer, _mapping, _string
from .identity import _cpu_max


def _validate_kernel_visibility(
    kernel: dict[str, Any], reference: str, cpus: int, physical_bytes: int, is_macos: bool
) -> None:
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


def _validate_runtime_parallelism(kernel: dict[str, Any], cpus: int) -> None:
    runtime = _mapping(kernel["runtime_parallelism"], "effective_limits.kernel.runtime_parallelism")
    _fields(runtime, {"product_available_parallelism", "v8_thread_pool_size", "worker_pool_size"}, "runtime_parallelism")
    for field, value in runtime.items():
        if _integer(value, f"runtime_parallelism.{field}", minimum=1) > cpus:
            raise InvalidEvidence(f"{field} exceeds the reference CPU count")


def _collect_ancestor_limits(
    ancestors: list[Any],
) -> tuple[list[set[int]], list[int], list[int], list[tuple[int, int] | None]]:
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
    return ancestor_sets, memory_limits, swap_limits, cpu_limits


def _validate_effective_cpus(
    cgroup: dict[str, Any], online: list[int], cpus: int,
    ancestor_sets: list[set[int]],
) -> None:
    expected_cpuset = set(online)
    for values in ancestor_sets:
        expected_cpuset &= values
    effective = _mapping(cgroup["effective"], "product_cgroup.effective")
    _fields(effective, {"cpuset_cpus", "cpu_max", "memory_max_bytes", "memory_swap_max_bytes"}, "product_cgroup.effective")
    if set(_int_list(effective["cpuset_cpus"], "product_cgroup.effective.cpuset_cpus")) != expected_cpuset:
        raise InvalidEvidence("effective cpuset does not match the kernel and all cgroup ancestors")
    if len(expected_cpuset) != cpus:
        raise InvalidEvidence("effective cpuset does not expose the reference CPU count")


def _validate_effective_memory(
    effective: dict[str, Any], reference: str, physical_bytes: int,
    memory_limits: list[int], swap_limits: list[int],
) -> int:
    product_bytes = PRODUCT_MEMORY_BYTES if reference == REFERENCE_ID else physical_bytes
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
    return expected_memory


def _validate_effective_cpu_max(
    effective: dict[str, Any], cpu_limits: list[tuple[int, int] | None]
) -> None:
    constrained = [limit for limit in cpu_limits if limit is not None]
    observed_effective = _cpu_max(effective["cpu_max"], "product_cgroup.effective.cpu_max")
    if constrained:
        best = min(constrained, key=lambda item: item[0] / item[1])
        if observed_effective is None or observed_effective[0] / observed_effective[1] > best[0] / best[1]:
            raise InvalidEvidence("effective cpu.max is less restrictive than an ancestor")
    elif observed_effective is not None:
        raise InvalidEvidence("effective cpu.max reports a quota absent from all ancestors")


def _validate_cpu_probe(cgroup: dict[str, Any], cpus: int) -> None:
    cpu_probe = _mapping(cgroup["cpu_probe"], "product_cgroup.cpu_probe")
    _fields(cpu_probe, {"saturated", "observed_parallelism", "effective_cpus"}, "cpu_probe")
    if not _boolean(cpu_probe["saturated"], "cpu_probe.saturated"):
        raise InvalidEvidence("CPU controller was not exercised by a saturation probe")
    if _integer(cpu_probe["observed_parallelism"], "cpu_probe.observed_parallelism", minimum=1) != cpus:
        raise InvalidEvidence("CPU saturation did not observe the reference effective limit")
    if _integer(cpu_probe["effective_cpus"], "cpu_probe.effective_cpus", minimum=1) != cpus:
        raise InvalidEvidence("CPU probe's effective capacity does not match the reference")


def _validate_memory_probe(cgroup: dict[str, Any], expected_memory: int) -> None:
    memory_probe = _mapping(cgroup["memory_probe"], "product_cgroup.memory_probe")
    _fields(memory_probe, {"result", "oom_kill_delta", "peak_bytes", "limit_bytes"}, "memory_probe")
    if memory_probe["result"] != "oom-kill" or _integer(memory_probe["oom_kill_delta"], "memory_probe.oom_kill_delta") < 1:
        raise InvalidEvidence("memory limit was not enforced by the bounded allocation probe")
    if _integer(memory_probe["limit_bytes"], "memory_probe.limit_bytes") != expected_memory:
        raise InvalidEvidence("memory enforcement probe used a different limit")
    if _integer(memory_probe["peak_bytes"], "memory_probe.peak_bytes") < expected_memory:
        raise InvalidEvidence("memory probe did not reach the effective limit")


def _validate_product_cgroup(
    cgroup: dict[str, Any], repeat: dict[str, Any], online: list[int], cpus: int,
    physical_bytes: int,
) -> None:
    _fields(cgroup, {"path", "ancestors", "effective", "cpu_probe", "memory_probe"}, "product_cgroup")
    product = _mapping(repeat["identity"]["product"], "identity.product")
    if _string(cgroup["path"], "product_cgroup.path") != product["cgroup"]:
        raise InvalidEvidence("observed cgroup membership does not match the product process")
    ancestors = cgroup["ancestors"]
    if not isinstance(ancestors, list) or not ancestors:
        raise InvalidEvidence("cgroup ancestor limit evidence is missing")
    ancestor_sets, memory_limits, swap_limits, cpu_limits = _collect_ancestor_limits(ancestors)
    _validate_effective_cpus(cgroup, online, cpus, ancestor_sets)
    reference = repeat["identity"]["reference_id"]
    effective = _mapping(cgroup["effective"], "product_cgroup.effective")
    expected_memory = _validate_effective_memory(
        effective, reference, physical_bytes, memory_limits, swap_limits)
    _validate_effective_cpu_max(effective, cpu_limits)
    _validate_cpu_probe(cgroup, cpus)
    _validate_memory_probe(cgroup, expected_memory)


def _validate_limit_snapshot(limits: dict[str, Any], repeat: dict[str, Any]) -> None:
    reference = repeat["identity"]["reference_id"]
    is_macos = reference in {"REF-MAC", "REF-MAC-VM-2C8G"}
    required = {"kernel"} if is_macos else {"kernel", "product_cgroup"}
    _fields(limits, required, "effective_limits")
    cpus, physical_bytes = HEADED_REFERENCES.get(
        reference, (REFERENCE_CPUS, REFERENCE_PHYSICAL_BYTES))
    kernel = _mapping(limits["kernel"], "effective_limits.kernel")
    _validate_kernel_visibility(kernel, reference, cpus, physical_bytes, is_macos)
    _validate_runtime_parallelism(kernel, cpus)
    if is_macos:
        if limits.get("platform") != "macos":
            raise InvalidEvidence("Mac references require native guest kernel observations")
        return
    _validate_product_cgroup(
        _mapping(limits["product_cgroup"], "effective_limits.product_cgroup"), repeat,
        _int_list(kernel["online_cpus"], "effective_limits.kernel.online_cpus"), cpus,
        physical_bytes)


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