"""Startup receipt validation for B-START-WARM and B-START-COLD."""

from __future__ import annotations

from typing import Any

from .errors import InvalidEvidence
from .fields import _boolean, _fields, _mapping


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