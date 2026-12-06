"""Tick-shape validation and W work-oracle scoring."""

from __future__ import annotations

from typing import Any

from .constants import (
    ALLOWED_GUARDS,
    ATTEMPT_MESSAGE,
    ATTEMPT_SOURCE,
    CONSUMPTION_SOURCE,
    RANGE_PREDICATE,
    W_OBSERVATION_SCHEMA,
)
from .errors import InvalidEvidence
from .fields import _boolean, _fields, _integer, _mapping, _number, _string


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


def _validate_tick_sequence(tick: dict[str, Any], label: str) -> None:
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


def _validate_tick_vitals(tick: dict[str, Any], label: str) -> None:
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


def _validate_tick_eat(tick: dict[str, Any], label: str) -> None:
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


def _validate_tick(tick: dict[str, Any], label: str) -> None:
    _validate_tick_sequence(tick, label)
    _validate_tick_vitals(tick, label)
    _validate_tick_eat(tick, label)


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