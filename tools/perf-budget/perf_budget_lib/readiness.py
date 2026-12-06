"""PT1a readiness consumers emitted from exact prerequisite artifacts."""

from __future__ import annotations

from typing import Any

from .constants import READINESS_SCHEMA, REFERENCE_ID
from .fields import _mapping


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


def _pt6_row_complete(row: dict[str, Any]) -> bool:
    return (
        isinstance(row["bot"], str)
        and isinstance(row["getter_family"], str)
        and type(row["count"]) is int
        and row["count"] >= 0
        and type(row["posted_generation"]) is int
        and row["posted_generation"] >= 1
        and type(row["consumed_game_tick"]) is int
        and row["consumed_game_tick"] >= 1
        and row["coverage_complete"] is True
    )


def _pt6_missing_scripts(catalog: list[Any], rows: dict[str, list[dict[str, Any]]]) -> list[str]:
    missing = []
    for script in catalog:
        if not isinstance(script, str) or script not in rows:
            missing.append(f"entity_getters.json:{script}")
            continue
        for row in rows[script]:
            if not _pt6_row_complete(row):
                missing.append(f"entity_getters.json:{script}:incomplete-observation")
    return missing


def _pt6_result(artifact: dict[str, Any], missing: list[str]) -> dict[str, Any]:
    if missing:
        return _consumer("BLOCKED_MEASUREMENT", missing)
    if type(artifact.get("positive_residual_opportunity")) is not bool:
        return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json:positive_residual_opportunity"])
    if not artifact["positive_residual_opportunity"]:
        return _consumer("DORMANT", decision="NO_POSITIVE_RESIDUAL_OPPORTUNITY")
    return _consumer("READY", decision="RANKING_DECIDABLE")


def _pt6_readiness(evidence: dict[str, Any]) -> dict[str, Any]:
    artifact = _artifact_value(evidence, "entity_getters.json")
    if artifact is None:
        return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json"])
    catalog = artifact.get("catalog_scripts")
    observations = artifact.get("observations")
    if not isinstance(catalog, list) or not catalog or not isinstance(observations, list):
        return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json:catalog_scripts/observations"])
    required = {"script", "bot", "getter_family", "count", "posted_generation", "consumed_game_tick", "coverage_complete"}
    rows: dict[str, list[dict[str, Any]]] = {}
    for raw in observations:
        if not isinstance(raw, dict) or not required <= raw.keys():
            return _consumer("BLOCKED_MEASUREMENT", ["entity_getters.json:named_observation_fields"])
        rows.setdefault(str(raw["script"]), []).append(raw)
    return _pt6_result(artifact, _pt6_missing_scripts(catalog, rows))


def _owner_population_row(
    row: dict[str, Any] | None, population: int, missing: list[str],
    revisions: set[tuple[Any, Any]],
) -> None:
    if row is None:
        missing.append(f"idle_owners.json:N={population}")
        return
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
        return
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
        _owner_population_row(by_n.get(population), population, missing, revisions)
    if len(revisions) != 1:
        missing.append("idle_owners.json:matching-product-pack-revisions")
    return not missing, missing


def _pt9_row_complete(row: Any) -> bool:
    return (
        isinstance(row, dict)
        and row.get("status") in {"WITHIN_BUDGET", "BUDGET_EXCEEDED"}
        and row.get("reference_id") == REFERENCE_ID
        and type(row.get("repeat_count")) is int
        and row["repeat_count"] == 3
        and row.get("readiness_attributed") is True
    )


def _pt9_readiness(evidence: dict[str, Any]) -> dict[str, Any]:
    rows = evidence.get("reference_rows")
    if not isinstance(rows, dict):
        return _consumer("BLOCKED_MEASUREMENT", ["B-START-WARM", "B-START-COLD"])
    selected: list[dict[str, Any]] = []
    missing: list[str] = []
    for budget in ("B-START-WARM", "B-START-COLD"):
        row = rows.get(budget)
        if _pt9_row_complete(row):
            selected.append(row)
        else:
            missing.append(budget)
    if missing or len(selected) != 2:
        return _consumer("BLOCKED_MEASUREMENT", missing)
    if any(row["status"] == "BUDGET_EXCEEDED" for row in selected):
        return _consumer("READY", decision="INVESTIGATE")
    return _consumer("DORMANT", decision="BOTH_STARTUP_ROWS_WITHIN_BUDGET")


def _pt1b_missing(evidence: dict[str, Any]) -> list[str]:
    missing = []
    for name in ("harness_schema.json", "three_repeat_runner", "w_negative_tests"):
        artifact = _artifact(evidence, name)
        if artifact is None:
            missing.append(name)
        elif name == "w_negative_tests" and not _ready_test_artifact(evidence, name):
            missing.append(f"{name}:tests-not-passed")
    return missing


def _common_missing(evidence: dict[str, Any]) -> list[str]:
    return [name for name in ("harness_schema.json", "accounting_hooks")
            if _artifact(evidence, name) is None]


def _pt8a_missing(evidence: dict[str, Any], owner_missing: list[str]) -> list[str]:
    missing = list(owner_missing)
    if not _ready_gate_artifact(evidence, "r1_settled"):
        missing.append("R1_SETTLED")
    return missing


def _pt8b_missing(
    evidence: dict[str, Any], idle_artifact: dict[str, Any] | None,
    owner_rows_valid: bool, owner_missing: list[str],
) -> list[str]:
    missing: list[str] = []
    if idle_artifact is None:
        missing.append("idle_owners.json")
    else:
        if not owner_rows_valid:
            missing.extend(owner_missing)
        ownership = idle_artifact.get("ownership_observations")
        if (not isinstance(ownership, dict) or ownership.get("headless_complete") is not True
                or ownership.get("render_attach_complete") is not True):
            missing.append("idle_owners.json:headless-and-render-attach-ownership")
    if not _ready_gate_artifact(evidence, "r2d_readiness"):
        missing.append("R2d_READINESS")
    return missing


def emit_readiness(raw_evidence: Any) -> dict[str, Any]:
    """Emit exact PT1a prerequisites; absent evidence remains blocked."""
    evidence = _mapping(raw_evidence, "readiness evidence")
    consumers: dict[str, dict[str, Any]] = {}
    missing_pt1b = _pt1b_missing(evidence)
    consumers["PT1b"] = (_consumer("BLOCKED_MEASUREMENT", missing_pt1b) if missing_pt1b
                         else _consumer("READY", decision="HARNESS_TESTS_PASS"))
    common_missing = _common_missing(evidence)
    consumers["PT2"] = (_consumer("BLOCKED_MEASUREMENT", common_missing) if common_missing
                        else _consumer("READY", decision="ACCOUNTING_HOOKS_READY"))
    pt3_missing = list(common_missing)
    if _artifact(evidence, "v21-2") is None:
        pt3_missing.append("V21-2")
    consumers["PT3"] = (_consumer("BLOCKED_MEASUREMENT", pt3_missing) if pt3_missing
                        else _consumer("READY", decision="ACCOUNTING_HOOKS_AND_V21-2_READY"))
    consumers["PT6"] = _pt6_readiness(evidence)
    idle_artifact = _artifact_value(evidence, "idle_owners.json")
    owner_rows_valid, owner_missing = (
        _owner_rows_ready(idle_artifact) if idle_artifact is not None else (False, ["idle_owners.json"]))
    pt8a_missing = _pt8a_missing(evidence, owner_missing)
    consumers["PT8a"] = (_consumer("BLOCKED_MEASUREMENT", pt8a_missing)
                         if not owner_rows_valid or pt8a_missing
                         else _consumer("READY", decision="N1_N10_OWNER_SLOPES_READY"))
    attach_missing = _pt8b_missing(evidence, idle_artifact, owner_rows_valid, owner_missing)
    consumers["PT8b"] = (_consumer("BLOCKED_MEASUREMENT", attach_missing) if attach_missing
                         else _consumer("READY", decision="OWNER_AND_ATTACH_OBSERVATIONS_READY"))
    consumers["PT9"] = _pt9_readiness(evidence)
    return {"schema": READINESS_SCHEMA, "consumers": consumers}