"""Loading and selecting the upstream end-to-end case manifest."""
from __future__ import annotations

import json
from pathlib import Path
import re

from live_map_lib.constants import (
    UPSTREAM_CASES_PATH,
    UPSTREAM_CASES_RELATIVE_PATH,
    UPSTREAM_SHARED_PATH_GLOBS,
)
from live_map_lib.globs import matches, matches_any
from live_map_lib.model import MapError, UpstreamCase, UpstreamManifest

_SHA_PATTERN = re.compile(r"[0-9a-fA-F]{40}")
_SHA256_PATTERN = re.compile(r"[0-9a-fA-F]{64}")
_CASE_ID_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]*")
_REQUIRED_CASE_FIELDS = frozenset(
    {
        "id",
        "path",
        "family",
        "capabilities",
        "deadline_seconds",
        "gate_class",
        "eligibility",
        "reason",
        "family_paths",
    }
)


def load_upstream_manifest(
    path: Path = UPSTREAM_CASES_PATH,
) -> UpstreamManifest:
    raw = _read_manifest(path)
    pin, abi_pin = _manifest_pins(raw)
    cases = _parse_manifest_cases(raw["cases"])
    if not any(case.eligibility == "adopted" for case in cases):
        raise MapError("upstream case metadata must include an adopted case")
    return UpstreamManifest(pin=pin, abi_pin=abi_pin, cases=tuple(cases))


def _read_manifest(path: Path) -> dict:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise MapError(f"cannot read upstream case metadata {path}: {error}") from error
    if not isinstance(raw, dict) or set(raw) != {"pin", "abi_pin", "cases"}:
        raise MapError(
            "upstream case metadata must contain only pin, abi_pin, and cases"
        )
    return raw


def _manifest_pins(raw: dict) -> tuple[str, str]:
    pin = raw["pin"]
    abi_pin = raw["abi_pin"]
    if not isinstance(pin, str) or _SHA_PATTERN.fullmatch(pin) is None:
        raise MapError("upstream case metadata pin must be a full 40-character commit")
    if not isinstance(abi_pin, str) or _SHA_PATTERN.fullmatch(abi_pin) is None:
        raise MapError("upstream case metadata abi_pin must be a full 40-character SHA")
    if not isinstance(raw["cases"], list):
        raise MapError("upstream case metadata cases must be an array")
    return pin, abi_pin


def _parse_manifest_cases(raw_cases: list) -> list[UpstreamCase]:
    cases: list[UpstreamCase] = []
    seen_ids: set[str] = set()
    seen_paths: set[str] = set()
    for index, entry in enumerate(raw_cases, start=1):
        label = f"upstream case {index}"
        cases.append(_parse_case_entry(entry, label, seen_ids, seen_paths))
    return cases


def _parse_case_entry(
    entry: object, label: str, seen_ids: set[str], seen_paths: set[str]
) -> UpstreamCase:
    if not isinstance(entry, dict) or set(entry) - (_REQUIRED_CASE_FIELDS | {"sha256"}) or not _REQUIRED_CASE_FIELDS.issubset(entry):
        raise MapError(f"{label} has invalid fields")
    source_sha256 = _case_sha256(entry.get("sha256"), label)
    case_id = _case_id(entry["id"], label, seen_ids)
    path_value = _case_path(entry["path"], label, seen_paths)
    family = _case_family(entry["family"], label)
    capabilities = _case_capabilities(entry["capabilities"], label)
    deadline = _case_deadline(entry["deadline_seconds"], label)
    gate_class = entry["gate_class"]
    eligibility = entry["eligibility"]
    reason = entry["reason"]
    _check_gate_eligibility(gate_class, eligibility, reason, label)
    family_paths = _case_family_paths(entry["family_paths"], label)
    return UpstreamCase(
        id=case_id,
        path=path_value,
        family=family,
        capabilities=tuple(capabilities),
        deadline_seconds=deadline,
        gate_class=gate_class,
        eligibility=eligibility,
        reason=reason,
        family_paths=tuple(family_paths),
        sha256=source_sha256,
    )


def _case_id(case_id: object, label: str, seen_ids: set[str]) -> str:
    if not isinstance(case_id, str) or _CASE_ID_PATTERN.fullmatch(case_id) is None:
        raise MapError(f"{label} id must be a safe case basename")
    if case_id in seen_ids:
        raise MapError(f"duplicate upstream case id: {case_id}")
    seen_ids.add(case_id)
    return case_id


def _case_path(path_value: object, label: str, seen_paths: set[str]) -> str:
    if (
        not isinstance(path_value, str)
        or not path_value.startswith("e2e/")
        or not path_value.endswith(".ts")
        or "\\" in path_value
        or any(part in ("", ".", "..") for part in path_value.split("/"))
    ):
        raise MapError(f"{label} path must be a relative e2e/*.ts path")
    if path_value in seen_paths:
        raise MapError(f"duplicate upstream case path: {path_value}")
    seen_paths.add(path_value)
    return path_value


def _case_family(family: object, label: str) -> str:
    if not isinstance(family, str) or not family.strip():
        raise MapError(f"{label} family must be a non-empty string")
    return family


def _case_capabilities(capabilities: object, label: str) -> list:
    if not isinstance(capabilities, list) or any(
        not isinstance(value, str) or not value for value in capabilities
    ):
        raise MapError(f"{label} capabilities must be an array of non-empty strings")
    return capabilities


def _case_deadline(deadline: object, label: str) -> int:
    if type(deadline) is not int or deadline < 1:
        raise MapError(f"{label} deadline_seconds must be a positive integer")
    return deadline


def _check_gate_eligibility(
    gate_class: object, eligibility: object, reason: object, label: str
) -> None:
    if gate_class not in ("gating", "non-gating"):
        raise MapError(f"{label} gate_class must be gating or non-gating")
    if eligibility not in ("adopted", "excluded"):
        raise MapError(f"{label} eligibility must be adopted or excluded")
    if eligibility == "excluded" and gate_class != "non-gating":
        raise MapError(f"{label} excluded cases must be non-gating")
    if not isinstance(reason, str) or (eligibility == "excluded" and not reason.strip()):
        raise MapError(f"{label} reason must explain each exclusion")


def _case_sha256(source_sha256: object, label: str) -> str | None:
    if source_sha256 is not None and (
        not isinstance(source_sha256, str)
        or _SHA256_PATTERN.fullmatch(source_sha256) is None
    ):
        raise MapError(f"{label} sha256 must be a 64-character digest")
    return source_sha256


def _case_family_paths(family_paths: object, label: str) -> list:
    if not isinstance(family_paths, list) or any(
        not isinstance(pattern, str)
        or not pattern
        or pattern.startswith("/")
        or "\\" in pattern
        for pattern in family_paths
    ):
        raise MapError(f"{label} family_paths must be relative glob strings")
    return family_paths


def select_upstream_cases(
    paths: list[str], manifest: UpstreamManifest
) -> tuple[UpstreamCase, ...]:
    adopted = tuple(case for case in manifest.cases if case.eligibility == "adopted")
    if not adopted:
        return ()
    full_corpus = any(
        matches(path, UPSTREAM_CASES_RELATIVE_PATH)
        or matches_any(path, list(UPSTREAM_SHARED_PATH_GLOBS))
        for path in paths
    )
    if full_corpus:
        return adopted

    selected_ids: set[str] = set()
    selected_families: set[str] = set()
    for path in paths:
        for case in adopted:
            if matches(path, case.path):
                selected_ids.add(case.id)
            if matches_any(path, list(case.family_paths)):
                selected_families.add(case.family)
    return tuple(
        case
        for case in adopted
        if case.id in selected_ids or case.family in selected_families
    )


def resolve_upstream_cases(
    manifest: UpstreamManifest, case_ids: list[str]
) -> tuple[UpstreamCase, ...]:
    if not case_ids or any(not case_id for case_id in case_ids):
        raise MapError("UEP_CASES must contain one or more comma-separated case ids")
    if len(set(case_ids)) != len(case_ids):
        raise MapError("UEP_CASES contains duplicate case ids")
    cases_by_id = {case.id: case for case in manifest.cases}
    missing = [case_id for case_id in case_ids if case_id not in cases_by_id]
    if missing:
        raise MapError(f"unknown upstream case ids: {', '.join(missing)}")
    excluded = [
        case_id
        for case_id in case_ids
        if cases_by_id[case_id].eligibility != "adopted"
    ]
    if excluded:
        raise MapError(f"UEP_CASES cannot select excluded cases: {', '.join(excluded)}")
    return tuple(cases_by_id[case_id] for case_id in case_ids)