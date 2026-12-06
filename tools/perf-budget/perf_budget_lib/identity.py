"""Reference, product, and engine identity validation for receipts."""

from __future__ import annotations

import json
import re
from typing import Any

from .constants import (
    HEADED_BUDGETS,
    HEADED_REFERENCES,
    REFERENCE_ID,
    GIB,
)
from .errors import InvalidEvidence
from .fields import _array, _boolean, _fields, _int_list, _integer, _mapping, _number, _string


def _validate_build_identity(build: dict[str, Any]) -> None:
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


def _frame_lane_projection(repeat: dict[str, Any]) -> str:
    lanes = _array(repeat.get("frame_lanes", []), "frame_lanes")
    return json.dumps([
        {**{key: lane.get(key) for key in ("lane", "manifest", "selected_account", "clock_id")},
         "accounts": [bot.get("account") for bot in _array(lane.get("bots", []), "F.bots")
                      if isinstance(bot, dict)]}
        for lane in lanes if isinstance(lane, dict)
    ], sort_keys=True)


def _identity_projection(repeat: dict[str, Any]) -> dict[str, Any]:
    """Project every identity component that must agree across the three repeats."""
    identity = _mapping(repeat["identity"], "identity")
    product = _mapping(identity.get("product"), "identity.product")
    engine = _mapping(identity.get("engine"), "identity.engine")
    build = _mapping(identity.get("build"), "identity.build")
    _validate_build_identity(build)
    return {
        "reference_id": identity.get("reference_id"),
        "reference_kind": identity.get("reference_kind"),
        "storage_identity": identity.get("storage_identity"),
        "product_host": product.get("physical_host_id"),
        "engine_host": engine.get("physical_host_id"),
        "engine_revision": engine.get("revision"),
        "engine_network_path": engine.get("network_path"),
        "build": json.dumps(build, sort_keys=True),
        "headed": json.dumps(identity.get("headed"), sort_keys=True),
        "frame_lanes": _frame_lane_projection(repeat),
    }


def _validate_reference_identity(identity: dict[str, Any], budget_id: str) -> str:
    _fields(identity, {"reference_id", "reference_kind", "storage_identity", "product", "engine"}, "identity")
    reference = _string(identity["reference_id"], "identity.reference_id")
    storage_identity = _string(identity["storage_identity"], "identity.storage_identity")
    allowed = HEADED_REFERENCES if budget_id in HEADED_BUDGETS else {REFERENCE_ID: None}
    if reference not in allowed:
        raise InvalidEvidence(f"unsupported reference {reference} for {budget_id}")
    if budget_id == "B-CPU-HEADED" and reference == "REF-MAC":
        raise InvalidEvidence("native Mac headed CPU is diagnostic, not B-CPU-HEADED")
    if budget_id in HEADED_BUDGETS:
        headed = _mapping(identity.get("headed"), "identity.headed")
        _fields(headed, {"os_build", "gpu", "driver", "backend", "display_id", "hypervisor"},
                "identity.headed")
        for field in ("os_build", "gpu", "driver", "backend", "display_id", "hypervisor"):
            _string(headed[field], f"identity.headed.{field}")
    if identity["reference_kind"] != "REFERENCE":
        raise InvalidEvidence("experiment identities cannot qualify as reference measurements")
    if storage_identity == "LX-CG38-v1":
        raise InvalidEvidence("LX-CG38-v1 is experiment-only and is not an adopted reference identity")
    return reference


def _validate_product_identity(identity: dict[str, Any]) -> dict[str, Any]:
    product = _mapping(identity["product"], "identity.product")
    _fields(product, {"host_id", "physical_host_id", "pid", "cgroup"}, "identity.product")
    _string(product["host_id"], "identity.product.host_id")
    _string(product["physical_host_id"], "identity.product.physical_host_id")
    _string(product["cgroup"], "identity.product.cgroup")
    _integer(product["pid"], "identity.product.pid", minimum=1)
    return product


def _validate_engine_reservation(engine: dict[str, Any], product: dict[str, Any]) -> None:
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
    if _string(engine["host_id"], "identity.engine.host_id") == _string(product["host_id"], "identity.product.host_id"):
        raise InvalidEvidence("engine and product share a host")
    if _string(engine["physical_host_id"], "identity.engine.physical_host_id") == _string(
            product["physical_host_id"], "identity.product.physical_host_id"):
        raise InvalidEvidence("engine and product share a physical host")
    if _string(engine["cgroup"], "identity.engine.cgroup") == _string(product["cgroup"], "identity.product.cgroup"):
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


def _expected_work_accounts(repeat: dict[str, Any]) -> set[str] | None:
    work = repeat.get("work")
    if not isinstance(work, dict) or not isinstance(work.get("bots"), list):
        return None
    accounts: set[str] = set()
    for index, bot in enumerate(work["bots"]):
        bot = _mapping(bot, f"work.bots[{index}]")
        _fields(bot, {"account"}, f"work.bots[{index}]")
        accounts.add(_string(bot["account"], f"work.bots[{index}].account"))
    return accounts


def _validate_census_sample(
    sample: Any, index: int, n: int, *, expected_accounts: set[str] | None,
    previous_time: int | None, previous_accounts: set[str] | None, repeat: dict[str, Any],
) -> tuple[int, set[str]]:
    label = f"account_census.samples[{index}]"
    sample = _mapping(sample, label)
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
    return time, account_set


def _validate_account_census(repeat: dict[str, Any], n: int) -> None:
    engine = _mapping(repeat["identity"]["engine"], "identity.engine")
    if _integer(engine["active_accounts"], "identity.engine.active_accounts") != n:
        raise InvalidEvidence("engine account census does not match the measured population")
    census = _mapping(engine["account_census"], "identity.engine.account_census")
    _fields(census, {"complete", "samples"}, "identity.engine.account_census")
    if not _boolean(census["complete"], "account_census.complete"):
        raise InvalidEvidence("engine account census does not cover the entire timed phase")
    samples = census["samples"]
    if not isinstance(samples, list) or len(samples) < 2:
        raise InvalidEvidence("engine account census needs start/end and every intervening account change")
    expected_accounts = _expected_work_accounts(repeat)
    previous_time: int | None = None
    previous_accounts: set[str] | None = None
    for index, sample in enumerate(samples):
        previous_time, previous_accounts = _validate_census_sample(
            sample, index, n, expected_accounts=expected_accounts, previous_time=previous_time,
            previous_accounts=previous_accounts, repeat=repeat)
    if (samples[0]["observed_monotonic_ns"] != repeat["started_monotonic_ns"]
            or samples[-1]["observed_monotonic_ns"] != repeat["finished_monotonic_ns"]):
        raise InvalidEvidence("engine account census does not span the timed phase")


def _validate_identity(repeat: dict[str, Any], n: int) -> None:
    identity = _mapping(repeat["identity"], "identity")
    _validate_reference_identity(identity, repeat["budget_id"])
    product = _validate_product_identity(identity)
    engine = _mapping(identity["engine"], "identity.engine")
    _validate_engine_reservation(engine, product)
    _validate_account_census(repeat, n)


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