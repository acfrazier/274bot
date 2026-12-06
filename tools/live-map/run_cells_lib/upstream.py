"""Upstream case selection, archive checks, and verdict-sink reading."""
from __future__ import annotations

import datetime
import hashlib
import json
import math
import os
import re
from pathlib import Path

import live_map
from run_cells_lib.models import UpstreamCaseResult

_VERDICT_SINK_KEYS = {"pin", "abi_pin", "host_commit", "results"}
_RESULT_VERDICTS = ("PASS", "FAIL", "UNSUPPORTED")
_CLASSIFICATIONS = frozenset(
    {
        "compat defect",
        "adapter defect",
        "upstream assumption",
        "environment",
    }
)
_SHA256_RE = re.compile(r"[0-9a-fA-F]{64}")


def upstream_cases_from_env(
    manifest: live_map.UpstreamManifest, raw_case_ids: str | None = None
) -> tuple[live_map.UpstreamCase, ...]:
    value = os.environ.get("UEP_CASES", "") if raw_case_ids is None else raw_case_ids
    case_ids = [part.strip() for part in value.split(",")]
    if not value.strip() or any(not case_id for case_id in case_ids):
        raise live_map.MapError(
            "run-cells: set UEP_CASES to one or more comma-separated adopted case ids"
        )
    return live_map.resolve_upstream_cases(manifest, case_ids)


def _check_archive_cases(archive: Path, cases) -> None:
    missing = [case.path for case in cases if not (archive / case.path).is_file()]
    if missing:
        raise live_map.MapError(
            f"run-cells: UEP_UPSTREAM is missing selected case files: {', '.join(missing)}"
        )


def _check_archive_hash(archive: Path, case) -> None:
    if case.sha256 is None:
        return
    try:
        actual_sha256 = hashlib.sha256(
            (archive / case.path).read_bytes()
        ).hexdigest()
    except OSError as error:
        raise live_map.MapError(
            f"run-cells: cannot read UEP_UPSTREAM case {case.id}: {error}"
        ) from error
    if actual_sha256 != case.sha256.lower():
        raise live_map.MapError(
            f"run-cells: UEP_UPSTREAM source hash does not match case {case.id}"
        )


def ensure_upstream_archive(
    archive_value: str | None, cases: tuple[live_map.UpstreamCase, ...]
) -> Path:
    if not archive_value:
        raise live_map.MapError(
            "run-cells: set UEP_UPSTREAM to the frozen upstream source archive"
        )
    archive = Path(archive_value)
    if not archive.is_absolute() or not archive.is_dir():
        raise live_map.MapError(
            f"run-cells: UEP_UPSTREAM must name an existing absolute directory: {archive}"
        )
    _check_archive_cases(archive, cases)
    for case in cases:
        _check_archive_hash(archive, case)
    return archive.resolve()


def _read_verdict_sink(sink_path: Path, prefix: str) -> dict:
    try:
        raw = json.loads(sink_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise live_map.MapError(f"{prefix}{error}") from error
    if not isinstance(raw, dict) or set(raw) != _VERDICT_SINK_KEYS:
        raise live_map.MapError(f"{prefix}expected pin, abi_pin, host_commit, and results")
    return raw


def _check_verdict_pins(raw: dict, manifest, host_commit: str, prefix: str) -> None:
    if raw["pin"] != manifest.pin or raw["abi_pin"] != manifest.abi_pin:
        raise live_map.MapError(f"{prefix}source or ABI pin does not match metadata")
    if raw["host_commit"] != host_commit:
        raise live_map.MapError(f"{prefix}host_commit does not match the selected repository")
    if not isinstance(raw["results"], list):
        raise live_map.MapError(f"{prefix}results must be an array")


def _case_metadata(case) -> dict:
    return {
        "id": case.id,
        "path": case.path,
        "family": case.family,
        "capabilities": list(case.capabilities),
        "deadline_seconds": case.deadline_seconds,
        "gate_class": case.gate_class,
        "eligibility": case.eligibility,
        "family_paths": list(case.family_paths),
    }


def _check_result_fields(result: dict, case, metadata: dict, prefix: str) -> None:
    case_id = case.id
    required_fields = set(metadata) | {
        "eligibility_reason",
        "reason",
        "verdict",
        "seconds",
        "sha256",
    }
    if set(result) not in (required_fields, required_fields | {"classification"}):
        raise live_map.MapError(f"{prefix}case {case_id} has unexpected result fields")
    if any(result.get(key) != value for key, value in metadata.items()):
        raise live_map.MapError(f"{prefix}metadata does not match case {case_id}")
    if result.get("eligibility_reason") != case.reason:
        raise live_map.MapError(
            f"{prefix}eligibility_reason does not match case {case_id}"
        )


def _check_verdict_and_reason(result: dict, case_id: str, prefix: str) -> tuple[str, str]:
    verdict = result.get("verdict")
    if verdict not in _RESULT_VERDICTS:
        raise live_map.MapError(f"{prefix}case {case_id} has an invalid verdict")
    reason = result.get("reason")
    if not isinstance(reason, str) or (verdict != "PASS" and not reason.strip()):
        raise live_map.MapError(f"{prefix}case {case_id} has an invalid result reason")
    return verdict, reason


def _check_verdict_seconds(result: dict, case_id: str, prefix: str) -> float:
    seconds = result.get("seconds")
    if isinstance(seconds, bool) or not isinstance(seconds, (int, float)):
        raise live_map.MapError(f"{prefix}case {case_id} has invalid seconds")
    try:
        seconds_value = float(seconds)
    except (OverflowError, ValueError):
        raise live_map.MapError(f"{prefix}case {case_id} has invalid seconds")
    if not math.isfinite(seconds_value) or seconds_value < 0:
        raise live_map.MapError(f"{prefix}case {case_id} has invalid seconds")
    return seconds_value


def _check_verdict_source_hash(
    result: dict, case, upstream_archive: Path, prefix: str
) -> None:
    case_id = case.id
    sha256 = result.get("sha256")
    if not isinstance(sha256, str) or _SHA256_RE.fullmatch(sha256) is None:
        raise live_map.MapError(f"{prefix}case {case_id} has an invalid source SHA-256")
    try:
        source_sha256 = hashlib.sha256(
            (upstream_archive / case.path).read_bytes()
        ).hexdigest()
    except OSError as error:
        raise live_map.MapError(
            f"{prefix}cannot read selected source file for {case_id}: {error}"
        ) from error
    if sha256.lower() != source_sha256 or (
        case.sha256 is not None and sha256.lower() != case.sha256.lower()
    ):
        raise live_map.MapError(f"{prefix}source hash does not match case {case_id}")


def _check_verdict_classification(
    result: dict, verdict: str, case_id: str, prefix: str
) -> str | None:
    classification = result.get("classification")
    if verdict == "FAIL":
        if not isinstance(classification, str) or classification not in _CLASSIFICATIONS:
            raise live_map.MapError(
                f"{prefix}failed case {case_id} needs a supported classification"
            )
    elif "classification" in result:
        raise live_map.MapError(
            f"{prefix}case {case_id} classification is only valid for FAIL"
        )
    return classification


def _verdict_case_result(
    result: dict, case, upstream_archive: Path, prefix: str
) -> UpstreamCaseResult:
    metadata = _case_metadata(case)
    _check_result_fields(result, case, metadata, prefix)
    verdict, reason = _check_verdict_and_reason(result, case.id, prefix)
    seconds_value = _check_verdict_seconds(result, case.id, prefix)
    _check_verdict_source_hash(result, case, upstream_archive, prefix)
    classification = _check_verdict_classification(result, verdict, case.id, prefix)
    return UpstreamCaseResult(
        id=case.id,
        verdict=verdict,
        gate_class=case.gate_class,
        reason=reason,
        seconds=seconds_value,
        classification=classification,
    )


def _lookup_expected_result(result: dict, expected: dict, actual: dict, prefix: str):
    if not isinstance(result, dict):
        raise live_map.MapError(f"{prefix}each result must be an object")
    case_id = result.get("id")
    if not isinstance(case_id, str) or case_id not in expected:
        raise live_map.MapError(f"{prefix}result has an unexpected case id")
    if case_id in actual:
        raise live_map.MapError(f"{prefix}duplicate result for {case_id}")
    return expected[case_id]


def read_upstream_verdict(
    sink_path: Path,
    *,
    manifest: live_map.UpstreamManifest,
    cases: tuple[live_map.UpstreamCase, ...],
    upstream_archive: Path,
    host_commit: str,
) -> tuple[UpstreamCaseResult, ...]:
    prefix = f"invalid upstream verdict sink {sink_path}: "
    raw = _read_verdict_sink(sink_path, prefix)
    _check_verdict_pins(raw, manifest, host_commit, prefix)
    expected = {case.id: case for case in cases}
    actual: dict[str, UpstreamCaseResult] = {}
    for result in raw["results"]:
        case = _lookup_expected_result(result, expected, actual, prefix)
        actual[case.id] = _verdict_case_result(result, case, upstream_archive, prefix)
    missing_ids = [case.id for case in cases if case.id not in actual]
    if missing_ids:
        raise live_map.MapError(
            f"{prefix}missing results for selected cases: {', '.join(missing_ids)}"
        )
    return tuple(actual[case.id] for case in cases)


def _utc_now() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")