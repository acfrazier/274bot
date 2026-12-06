"""Storage attribution validation for receipts."""

from __future__ import annotations

from typing import Any

from .errors import InvalidEvidence
from .fields import _boolean, _fields, _integer, _mapping, _string


def _validate_storage_identity(
    storage: dict[str, Any], repeat: dict[str, Any], cold: bool
) -> str:
    identity = _string(storage["identity"], "storage.identity")
    _string(storage["label"], "storage.label")
    if identity == "LX-CG38-v1" or "LX-CG38-v1" in storage["label"]:
        raise InvalidEvidence("LX-CG38-v1 is an experiment-only storage label, not a reference")
    if identity != repeat["identity"]["storage_identity"]:
        raise InvalidEvidence("storage identity differs from the configuration identity")
    _string(storage["class"], "storage.class")
    if cold and storage["class"] != "physical_slow_hdd":
        raise InvalidEvidence("REF-LX cold-start storage must identify the physical slow-HDD path")
    return _string(storage["device_id"], "storage.device_id")


def _validate_file_roots(storage: dict[str, Any], device: str) -> None:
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


def _validate_storage_attribution(
    storage: dict[str, Any], repeat: dict[str, Any], device: str
) -> None:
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


def _validate_cold_cache(storage: dict[str, Any]) -> None:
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


def _validate_storage(repeat: dict[str, Any], *, cold: bool) -> None:
    storage = _mapping(repeat["storage"], "storage")
    _fields(storage, {"identity", "label", "class", "device_id", "file_roots", "attribution"}, "storage")
    device = _validate_storage_identity(storage, repeat, cold)
    _validate_file_roots(storage, device)
    _validate_storage_attribution(storage, repeat, device)
    if cold:
        _validate_cold_cache(storage)