"""Scoring of the W work oracle and the idle tick-order oracle."""

from __future__ import annotations

from typing import Any

from .constants import (
    ALLOWED_GUARDS,
    ATTEMPT_MESSAGE,
    ATTEMPT_SOURCE,
    W_OBSERVATION_SCHEMA,
)
from .errors import InvalidEvidence
from .fields import _boolean, _fields, _integer, _mapping, _string
from .work_ticks import (
    _attempt_events,
    _bank_start,
    _eat_support,
    _route_progress,
    _tick_required,
    _validate_closing_emission,
    _validate_tick,
)


class _WorkScore:
    """Mutable accumulators shared across the W-oracle scoring passes."""

    def __init__(self) -> None:
        self.failures: list[str] = []
        self.workload_issues: list[str] = []
        self.pacing_invalid = False
        self.support_by_half = [0, 0]
        self.total_attempts = 0


def _score_work_half(row: dict[str, Any], index: int, score: _WorkScore) -> dict[str, Any]:
    label = f"work.halves[{index}]"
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
            score.failures.append(f"{label}.{field} is nonzero")
    lag = _integer(row["max_ingest_lag_ticks"], f"{label}.max_ingest_lag_ticks")
    if lag >= 2:
        score.failures.append(f"{label} ingest lag reached two ticks")
    if emitted < 49:
        score.pacing_invalid = True
    if consumed < emitted:
        score.failures.append(f"{label} did not consume every emitted tick")
    return {"emitted_ticks": emitted, "consumed_ticks": consumed}


def _score_work_halves(halves: Any, score: _WorkScore) -> list[dict[str, Any]]:
    if not isinstance(halves, list) or len(halves) != 2:
        raise InvalidEvidence("work.halves must contain the two 30-second halves")
    half_values: list[dict[str, Any]] = []
    for index, half in enumerate(halves):
        half_values.append(_score_work_half(_mapping(half, f"work.halves[{index}]"), index, score))
    return half_values


def _score_work_root(root: dict[str, Any], score: _WorkScore) -> list[dict[str, Any]]:
    if root["schema"] != W_OBSERVATION_SCHEMA:
        raise InvalidEvidence(f"work.schema must be {W_OBSERVATION_SCHEMA}")
    for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks", "max_ingest_lag_ticks"):
        value = _integer(root[field], f"work.{field}")
        if value > 0 and field != "max_ingest_lag_ticks":
            score.failures.append(f"work.{field}={value}")
    if root["max_ingest_lag_ticks"] >= 2:
        score.failures.append("ingest lag reached two ticks")
    return _score_work_halves(root["halves"], score)


def _require_work_bots(bots: Any, expected_population: int | None) -> list[dict[str, Any]]:
    if not isinstance(bots, list) or not bots:
        raise InvalidEvidence("work.bots must contain every measured bot")
    if expected_population is not None and len(bots) != expected_population:
        raise InvalidEvidence(
            f"work.bots has {len(bots)} account traces; expected {expected_population}"
        )
    return bots


def _required_ticks(bot: dict[str, Any], label: str) -> list[dict[str, Any]]:
    raw_ticks = bot["ticks"]
    if not isinstance(raw_ticks, list) or not raw_ticks:
        raise InvalidEvidence(f"{label}.ticks must contain the complete observation window")
    ticks = [_tick_required(tick, f"{label}.ticks[{index}]") for index, tick in enumerate(raw_ticks)]
    for index, tick in enumerate(ticks):
        _validate_tick(tick, f"{label}.ticks[{index}]")
    return ticks


def _validate_tick_chain(ticks: list[dict[str, Any]], label: str, failures: list[str]) -> None:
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


def _validate_tick_ingest(ticks: list[dict[str, Any]], label: str, failures: list[str]) -> None:
    for tick_index, tick in enumerate(ticks):
        if tick["emit_seq"] != tick["recv_seq"]:
            raise InvalidEvidence(f"{label}.ticks[{tick_index}] has no one-to-one emit/receive mapping")
        if tick["consume_seq"] > tick["emit_seq"]:
            raise InvalidEvidence(f"{label}.ticks[{tick_index}] consume sequence exceeds emission")
        lag = tick["emit_seq"] - tick["consume_seq"]
        if lag >= 2:
            failures.append(f"{label}.ticks[{tick_index}] ingest lag reached two ticks")


def _guard_attempts(
    bot: dict[str, Any], label: str, account: str, ticks: list[dict[str, Any]]
) -> list[dict[str, Any]]:
    tick_by_engine = {tick["engine_tick"]: tick for tick in ticks}
    closing_tick = bot["closing_emission"]["engine_tick"]
    last_guard = ticks[-1]["guard_id"]
    return [
        event for event in _attempt_events(bot, label)
        if event["account"] == account
        and event["target_id"] in ALLOWED_GUARDS
        and event["message"] == ATTEMPT_MESSAGE
        and event["message_source"] == ATTEMPT_SOURCE
        and (
            (event["engine_tick"] in tick_by_engine
             and event["target_id"] == tick_by_engine[event["engine_tick"]]["guard_id"])
            or (event["engine_tick"] == closing_tick
                and event["target_id"] == last_guard)
        )
    ]


class _BotWalk:
    """Mutable per-bot state while walking the W observation window."""

    def __init__(self, label: str, score: _WorkScore) -> None:
        self.label = label
        self.score = score
        self.support: set[int] = set()
        self.due_ticks: list[int] = []
        self.previous: dict[str, Any] | None = None
        self.bank_active = False
        self.last_eat_until = 0
        self.last_eat_sequence = 0
        self.last_eat_valid = False
        self.eligible_ticks = 0

    def _pre_window_bank(self, boundary: dict[str, Any]) -> None:
        bank_start = boundary.get("bank_start")
        if bank_start is None:
            return
        bank_start = _tick_required(bank_start, f"{self.label}.pre_window.bank_start")
        _validate_tick(bank_start, f"{self.label}.pre_window.bank_start")
        if not _bank_start(bank_start) or bank_start["engine_tick"] > self.previous["engine_tick"]:
            raise InvalidEvidence(f"{self.label} pre-window bank exception has no justified opening")
        self.bank_active = (self.previous["food_count"] < 22
                            or self.previous["bank_interface_state"] != "closed")

    def _pre_window_eat(self, boundary: dict[str, Any]) -> None:
        accepted_eat = boundary.get("accepted_eat")
        if accepted_eat is None:
            return
        accepted_eat = _tick_required(accepted_eat, f"{self.label}.pre_window.accepted_eat")
        _validate_tick(accepted_eat, f"{self.label}.pre_window.accepted_eat")
        if accepted_eat["action"] != "eat" or accepted_eat["engine_tick"] > self.previous["engine_tick"]:
            raise InvalidEvidence(f"{self.label} pre-window eat does not precede the observation")
        self.last_eat_until, self.last_eat_sequence, self.last_eat_valid = _eat_support(
            accepted_eat, f"{self.label}.pre_window.accepted_eat", 0, self.score.failures)

    def pre_window(self, bot: dict[str, Any], ticks: list[dict[str, Any]]) -> None:
        boundary = bot.get("pre_window")
        if boundary is None:
            return
        boundary = _mapping(boundary, f"{self.label}.pre_window")
        _fields(boundary, {"tick"}, f"{self.label}.pre_window")
        self.previous = _tick_required(boundary["tick"], f"{self.label}.pre_window.tick")
        _validate_tick(self.previous, f"{self.label}.pre_window.tick")
        if self.previous["engine_tick"] + 1 != ticks[0]["engine_tick"]:
            raise InvalidEvidence(f"{self.label} pre-window state is not the preceding tick boundary")
        self._pre_window_bank(boundary)
        self._pre_window_eat(boundary)

    def _tick_hygiene(self, tick: dict[str, Any], index: int) -> None:
        tick_label = f"{self.label}.ticks[{index}]"
        if not tick["connected"] or not tick["ready"] or tick["run_state"] != "Running":
            self.score.failures.append(f"{tick_label} disconnected, unready, or stopped while W was timed")
        if not tick["scene_complete"] or not tick["inventory_complete"]:
            raise InvalidEvidence(f"{tick_label} scene or inventory observation is incomplete")
        if not tick["world_members"] or tick["thieving_level"] < 40:
            self.score.workload_issues.append(f"{tick_label} is not eligible for the configured Guard workload")
        if tick["handler_block"] not in (None, "afk_event"):
            raise InvalidEvidence(f"{tick_label} uses an unnamed handler-block exemption")

    def _tick_eat(self, tick: dict[str, Any], index: int, current_tick: int) -> None:
        tick_label = f"{self.label}.ticks[{index}]"
        if tick["action"] == "eat":
            self.last_eat_until, self.last_eat_sequence, self.last_eat_valid = _eat_support(
                tick, tick_label, self.last_eat_sequence, self.score.failures)
            if self.last_eat_valid and self.last_eat_until > current_tick:
                self.support.add(index)
        elif tick["consumption_accepted"] or tick["consumption_message"] is not None:
            self.score.failures.append(f"{tick_label} reports consumption outside an eat action")
        if tick["eat_delay_until_tick"] is not None and current_tick < tick["eat_delay_until_tick"]:
            if self.last_eat_until < tick["eat_delay_until_tick"]:
                raise InvalidEvidence(f"{tick_label} eat delay has no prior accepted eat")
        eat_active = self.last_eat_valid and current_tick < self.last_eat_until
        if eat_active:
            self.support.add(index)

    def _tick_bank(self, tick: dict[str, Any], index: int, tick_label: str) -> None:
        if tick["action"] != "bank":
            return
        if not self.bank_active:
            self.score.failures.append(f"{tick_label} bank action has no recorded start condition")
        if self.previous is None:
            raise InvalidEvidence(f"{tick_label} bank progress has no preceding state")
        progressed = (
            tick["bank_interface_state"] != self.previous["bank_interface_state"]
            or abs(tick["food_count"] - 22) < abs(self.previous["food_count"] - 22)
        )
        if not progressed:
            self.score.failures.append(f"{tick_label} bank tick did not change interface or move food toward 22")
        elif self.bank_active:
            self.support.add(index)

    def _tick_move(self, tick: dict[str, Any], index: int, tick_label: str) -> None:
        if tick["action"] == "move":
            if _route_progress(tick, self.previous, self.bank_active, tick_label, self.score.failures):
                self.support.add(index)
            else:
                self.score.failures.append(
                    f"{tick_label} move tick changed neither tile on frozen target nor pinned wait")
        elif tick["transport_wait"] is not None:
            raise InvalidEvidence(f"{tick_label} reports a transport wait outside a move action")

    def _tick_range(self, tick: dict[str, Any], action: str, current_tick: int,
                    tick_label: str, eat_active: bool) -> None:
        if (not tick["guard_in_operable_range"] and action != "move"
                and not (self.bank_active and action == "bank") and not eat_active):
            self.score.failures.append(
                f"{tick_label} remained out of range without a progressing route or pinned wait")
        if self.bank_active and action == "none" and not eat_active:
            self.score.failures.append(f"{tick_label} bank excursion made no progress")

    def _tick_due(self, tick: dict[str, Any], index: int, current_tick: int,
                  action: str, eat_active: bool) -> None:
        if (
            action == "none" and index not in self.support and not self.bank_active
            and tick["guard_visible"] and tick["guard_in_operable_range"]
            and tick["connected"] and tick["ready"] and tick["run_state"] == "Running"
            and tick["scene_complete"] and tick["inventory_complete"]
            and tick["world_members"] and tick["thieving_level"] >= 40
            and tick["lastcombat_tick"] + 8 <= current_tick
            and tick["handler_block"] is None and not tick["delayed"]
            and tick["stunned_until"] <= current_tick
            and tick["action_delay_until"] <= current_tick
        ):
            self.due_ticks.append(current_tick)
            self.eligible_ticks += 1

    def tick(self, tick: dict[str, Any], index: int) -> None:
        current_tick = tick["engine_tick"]
        tick_label = f"{self.label}.ticks[{index}]"
        self._tick_hygiene(tick, index)
        action = tick["action"]
        if action not in {"none", "eat", "bank", "move"}:
            raise InvalidEvidence(f"{tick_label}.action is not a named W action")
        bank_walk = action == "move" and tick["frozen_target_id"] not in ALLOWED_GUARDS
        if bank_walk and (tick["food_count"] <= 3 or tick["engine_inventory_refusal"]):
            self.bank_active = True
        if tick["engine_inventory_refusal"] and not tick["bank_excursion_start"] and not bank_walk:
            self.score.failures.append(f"{tick_label} inventory refusal did not open a bank exception")
        if tick["bank_excursion_start"]:
            if action not in {"bank", "move"} or not _bank_start(tick):
                self.score.failures.append(
                    f"{tick_label} bank exception started without food <= 3 or same-tick refusal")
            else:
                self.bank_active = True
        self._tick_eat(tick, index, current_tick)
        eat_active = self.last_eat_valid and current_tick < self.last_eat_until
        self._tick_bank(tick, index, tick_label)
        self._tick_move(tick, index, tick_label)
        self._tick_range(tick, action, current_tick, tick_label, eat_active)
        self._tick_due(tick, index, current_tick, action, eat_active)
        if tick["food_count"] >= 22 and tick["bank_interface_state"] == "closed":
            self.bank_active = False
        self.previous = tick

    def walk(self, ticks: list[dict[str, Any]]) -> None:
        for index, tick in enumerate(ticks):
            self.tick(tick, index)


def _score_bot_halves(
    walk: _BotWalk, account: str, ticks: list[dict[str, Any]],
    half_values: list[dict[str, Any]], in_window_attempts: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    bot_halves = []
    start = 0
    for half_index, half in enumerate(half_values):
        end = start + half["emitted_ticks"]
        half_ticks = {tick["engine_tick"] for tick in ticks[start:end]}
        count = sum(event["engine_tick"] in half_ticks for event in in_window_attempts)
        support_count = sum(start <= index < end for index in walk.support)
        walk.score.support_by_half[half_index] += support_count
        minimum = (half["emitted_ticks"] - support_count) // 12
        if minimum < 1:
            walk.score.workload_issues.append(
                f"{account} half {half_index + 1} has no content-derived minimum attempt")
        if count < minimum:
            walk.score.failures.append(
                f"{account} half {half_index + 1} has {count} attempts, below floor {minimum}")
        bot_halves.append({**half, "support_ticks": support_count,
                           "minimum_pick_attempts": minimum, "pick_attempts": count})
        start = end
    return bot_halves


def _score_work_bot(
    raw_bot: Any, bot_index: int, accounts: set[str], half_values: list[dict[str, Any]],
    score: _WorkScore,
) -> dict[str, Any]:
    label = f"work.bots[{bot_index}]"
    bot = _mapping(raw_bot, label)
    _fields(bot, {"account", "ticks", "attempt_witnesses", "closing_emission"}, label)
    account = _string(bot["account"], f"{label}.account")
    if account in accounts:
        raise InvalidEvidence(f"duplicate account in W trace: {account}")
    accounts.add(account)
    ticks = _required_ticks(bot, label)
    if len(ticks) != sum(item["emitted_ticks"] for item in half_values):
        raise InvalidEvidence(f"{label}.ticks does not cover every in-window engine emission")
    _validate_tick_chain(ticks, label, score.failures)
    _validate_tick_ingest(ticks, label, score.failures)
    _validate_closing_emission(bot["closing_emission"], ticks[-1], label, score.failures)
    valid_attempts = _guard_attempts(bot, label, account, ticks)
    walk = _BotWalk(label, score)
    walk.pre_window(bot, ticks)
    walk.walk(ticks)
    if walk.eligible_ticks == 0:
        score.workload_issues.append(f"{account} had no eligible Guard work")
    tick_by_engine = {tick["engine_tick"]: tick for tick in ticks}
    for due in walk.due_ticks:
        if not any(event["engine_tick"] in (due, due + 1)
                   and event["target_id"] == tick_by_engine[due]["guard_id"]
                   for event in valid_attempts):
            score.failures.append(
                f"{account} had an eligible due tick {due} without its content-message attempt")
    in_window_attempts = [event for event in valid_attempts if event["engine_tick"] in tick_by_engine]
    bot_halves = _score_bot_halves(walk, account, ticks, half_values, in_window_attempts)
    score.total_attempts += len(in_window_attempts)
    return {"account": account, "eligible_ticks": walk.eligible_ticks,
            "attempts": len(in_window_attempts), "halves": bot_halves}


def _work_status(score: _WorkScore) -> str:
    if score.failures:
        return "FAIL"
    if score.pacing_invalid:
        return "INVALID_ENGINE_PACING"
    if score.workload_issues:
        return "INVALID_WORKLOAD"
    return "PASS"


def score_work_oracle(
    work: Any, *, expected_population: int | None = None
) -> dict[str, Any]:
    """Score the W work oracle: every tick, attempt, eat, bank, and move."""
    score = _WorkScore()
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
        half_values = _score_work_root(root, score)
        bots = _require_work_bots(root["bots"], expected_population)
        accounts: set[str] = set()
        bot_results: list[dict[str, Any]] = []
        for bot_index, raw_bot in enumerate(bots):
            bot_results.append(
                _score_work_bot(raw_bot, bot_index, accounts, half_values, score))
        status = _work_status(score)
        return {
            "status": status,
            "attempts": score.total_attempts,
            "support_ticks_per_half": score.support_by_half,
            "halves": [
                {
                    key: sum(bot["halves"][index][key] for bot in bot_results)
                    for key in ("emitted_ticks", "consumed_ticks", "support_ticks",
                                "minimum_pick_attempts", "pick_attempts")
                }
                for index, half in enumerate(half_values)
            ],
            "bots": bot_results,
            "failures": score.failures,
            "invalid_reasons": (
                ["fewer than 49 engine emissions in a 30-second half"] if score.pacing_invalid else []
            ),
            "workload_issues": score.workload_issues,
        }
    except InvalidEvidence as exc:
        return {
            "status": "INVALID",
            "attempts": 0,
            "halves": [],
            "bots": [],
            "failures": score.failures,
            "workload_issues": score.workload_issues,
            "invalid_reasons": [str(exc)],
        }


def _score_idle_root(root: dict[str, Any], failures: list[str]) -> None:
    if root["schema"] != W_OBSERVATION_SCHEMA:
        raise InvalidEvidence(f"work.schema must be {W_OBSERVATION_SCHEMA}")
    for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks"):
        if _integer(root[field], f"work.{field}"):
            failures.append(f"work.{field} is nonzero")
    if _integer(root["max_ingest_lag_ticks"], "work.max_ingest_lag_ticks") >= 2:
        failures.append("ingest lag reached two ticks")


def _idle_half(half: Any, index: int, failures: list[str]) -> tuple[dict[str, Any], bool]:
    label = f"work.halves[{index}]"
    half = _mapping(half, label)
    _fields(
        half,
        {"emitted_ticks", "consumed_ticks", "tick_order_errors", "duplicate_ticks",
         "missing_consumed_ticks", "max_ingest_lag_ticks"},
        label,
    )
    emitted = _integer(half["emitted_ticks"], f"{label}.emitted_ticks")
    consumed = _integer(half["consumed_ticks"], f"{label}.consumed_ticks")
    pacing_invalid = emitted < 49
    if consumed < emitted:
        failures.append(f"half {index + 1} has unconsumed emissions")
    if any(
        _integer(half[field], f"{label}.{field}")
        for field in ("tick_order_errors", "duplicate_ticks", "missing_consumed_ticks")
    ):
        failures.append(f"half {index + 1} has tick-order or consumption errors")
    if _integer(half["max_ingest_lag_ticks"], f"{label}.max_ingest_lag_ticks") >= 2:
        failures.append(f"half {index + 1} ingest lag reached two ticks")
    return {"emitted_ticks": emitted, "consumed_ticks": consumed}, pacing_invalid


def _score_idle_halves(halves: Any, failures: list[str]) -> tuple[list[dict[str, Any]], bool]:
    if not isinstance(halves, list) or len(halves) != 2:
        raise InvalidEvidence("idle work requires two 30-second halves")
    summary: list[dict[str, Any]] = []
    pacing_invalid = False
    for index, half in enumerate(halves):
        row, half_pacing = _idle_half(half, index, failures)
        pacing_invalid = pacing_invalid or half_pacing
        summary.append(row)
    return summary, pacing_invalid


def _idle_tick(tick: Any, tick_label: str, failures: list[str]) -> dict[str, Any]:
    tick = _mapping(tick, tick_label)
    _fields(
        tick,
        {"engine_tick", "emit_seq", "recv_seq", "consume_seq", "connected", "ready", "run_state"},
        tick_label,
    )
    connected = _boolean(tick["connected"], f"{tick_label}.connected")
    ready = _boolean(tick["ready"], f"{tick_label}.ready")
    _string(tick["run_state"], f"{tick_label}.run_state")
    if not connected or not ready:
        failures.append(f"{tick_label} disconnected or unready while idle was timed")
    row = {
        "engine_tick": _integer(tick["engine_tick"], f"{tick_label}.engine_tick", minimum=0),
        "emit_seq": _integer(tick["emit_seq"], f"{tick_label}.emit_seq", minimum=1),
        "recv_seq": _integer(tick["recv_seq"], f"{tick_label}.recv_seq", minimum=1),
        "consume_seq": _integer(tick["consume_seq"], f"{tick_label}.consume_seq", minimum=1),
    }
    if row["emit_seq"] != row["recv_seq"]:
        raise InvalidEvidence(f"{tick_label} has no one-to-one emit/receive mapping")
    if row["consume_seq"] > row["emit_seq"]:
        raise InvalidEvidence(f"{tick_label} consume sequence exceeds emission")
    if row["emit_seq"] - row["consume_seq"] >= 2:
        failures.append(f"{tick_label} ingest lag reached two ticks")
    return row


def _validate_idle_chain(
    tick: dict[str, Any], previous: dict[str, Any], label: str, failures: list[str]
) -> None:
    if tick["engine_tick"] <= previous["engine_tick"]:
        failures.append(f"{label} engine tick order is not strictly increasing")
    if tick["emit_seq"] != previous["emit_seq"] + 1:
        failures.append(f"{label} engine emit sequence has a gap or duplicate")
    if tick["recv_seq"] != previous["recv_seq"] + 1:
        raise InvalidEvidence(f"{label} receive sequence is not a complete one-to-one mapping")
    if tick["consume_seq"] <= previous["consume_seq"]:
        failures.append(f"{label} consumed sequence is duplicate or out of order")


def _score_idle_bot(raw_bot: Any, index: int, expected_ticks: int, accounts: set[str],
                    failures: list[str]) -> None:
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
    ticks: list[dict[str, Any]] = []
    for tick_index, raw_tick in enumerate(raw_ticks):
        row = _idle_tick(raw_tick, f"{label}.ticks[{tick_index}]", failures)
        if ticks:
            _validate_idle_chain(row, ticks[-1], label, failures)
        ticks.append(row)
    _validate_closing_emission(bot["closing_emission"], ticks[-1], label, failures)


def _score_idle_body(work: Any, expected_population: int) -> dict[str, Any]:
    failures: list[str] = []
    root = _mapping(work, "work")
    _fields(
        root,
        {"schema", "tick_order_errors", "duplicate_ticks", "missing_consumed_ticks",
         "max_ingest_lag_ticks", "halves", "bots"},
        "work",
    )
    _score_idle_root(root, failures)
    summary, pacing_invalid = _score_idle_halves(root["halves"], failures)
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
        _score_idle_bot(raw_bot, index, expected_ticks, accounts, failures)
    status = "FAIL" if failures else "INVALID_ENGINE_PACING" if pacing_invalid else "PASS"
    return {"status": status, "failures": failures, "halves": summary}


def _score_idle_work(work: Any, expected_population: int) -> dict[str, Any]:
    try:
        return _score_idle_body(work, expected_population)
    except InvalidEvidence as exc:
        return {"status": "INVALID", "failures": [], "invalid_reasons": [str(exc)], "halves": []}