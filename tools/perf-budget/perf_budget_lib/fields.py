"""Primitive receipt-field validators shared by every domain."""

from __future__ import annotations

import math
import re
from typing import Any

from .constants import BUDGETS, REPEAT_SCHEMA
from .errors import InvalidEvidence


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


def _array(value: Any, label: str) -> list[Any]:
    if not isinstance(value, list):
        raise InvalidEvidence(f"{label} must be an array")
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