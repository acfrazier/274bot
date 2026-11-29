import copy
import importlib.util
import json
import pathlib
import unittest


SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "perf_budget.py"
SPEC = importlib.util.spec_from_file_location("perf_budget", SCRIPT)
perf_budget = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(perf_budget)


MESSAGE = "You attempt to pick the guard's pocket."
MESSAGE_SOURCE = "CONTENT/scripts/skill_thieving/scripts/thieving.rs2:4"
RANGE_PREDICATE = "Player.inOperableDistance"


def good_tick(tick, last_attempt):
    delay_until = 0 if last_attempt is None else last_attempt + 11
    return {
        "engine_tick": tick,
        "emit_seq": tick + 1,
        "recv_seq": tick + 1,
        "consume_seq": tick + 1,
        "connected": True,
        "ready": True,
        "run_state": "Running",
        "scene_complete": True,
        "inventory_complete": True,
        "guard_id": "guard1",
        "guard_visible": True,
        "range_predicate": RANGE_PREDICATE,
        "guard_in_operable_range": True,
        "world_members": True,
        "thieving_level": 40,
        "lastcombat_tick": 0,
        "handler_block": None,
        "delayed": False,
        "stunned_until": delay_until,
        "action_delay_until": delay_until,
        "hp": 100,
        "food_count": 4,
        "eat_threshold": {
            "captured": True,
            "max_hp": 100,
            "heal": 10,
            "min_hp": 20,
            "returned_hp": 90,
            "loadout_unchanged": True,
        },
        "eat_delay_until_tick": None,
        "engine_inventory_refusal": False,
        "inventory_refusal_reason": None,
        "bank_excursion_start": False,
        "bank_interface_state": "closed",
        "action": "none",
        "food_count_before": 4,
        "consumption_accepted": False,
        "consumption_message_sequence": None,
        "consumption_message": None,
        "consumption_message_source": None,
        "tile": [3200, 3200, 0],
        "frozen_target_id": "guard1",
        "transport_wait": None,
    }


def good_work(bot_count=1):
    attempts = []
    ticks = []
    last_attempt = None
    sequence = 0
    attempt_ticks = {8, 20, 32, 44, 56, 68, 80, 92}
    for tick in range(100):
        row = good_tick(tick, last_attempt)
        ticks.append(row)
        if tick in attempt_ticks:
            sequence += 1
            attempts.append(
                {
                    "message_sequence": sequence,
                    "engine_tick": tick,
                    "account": "alice",
                    "target_id": "guard1",
                    "message": MESSAGE,
                    "message_source": MESSAGE_SOURCE,
                }
            )
            last_attempt = tick
    half = {
        "emitted_ticks": 50,
        "consumed_ticks": 50,
        "tick_order_errors": 0,
        "duplicate_ticks": 0,
        "missing_consumed_ticks": 0,
        "max_ingest_lag_ticks": 0,
    }
    first_bot = {
        "account": "alice",
        "guard_id": "guard1",
        "range_predicate": RANGE_PREDICATE,
        "ticks": ticks,
        "attempt_witnesses": attempts,
        "closing_emission": {
            "engine_tick": 100,
            "emit_seq": 101,
            "recv_seq": 101,
            "consume_seq": 100,
            "last_window_consumed": True,
        },
    }
    bots = [first_bot]
    for index in range(2, bot_count + 1):
        account = f"bot-{index}"
        bot = copy.deepcopy(first_bot)
        bot["account"] = account
        for attempt in bot["attempt_witnesses"]:
            attempt["account"] = account
        bots.append(bot)
    return {
        "schema": "274bot-w-observation-v1",
        "tick_order_errors": 0,
        "duplicate_ticks": 0,
        "missing_consumed_ticks": 0,
        "max_ingest_lag_ticks": 0,
        "halves": [copy.deepcopy(half), copy.deepcopy(half)],
        "bots": bots,
    }


def good_repeat(index, start, end, budget_id="B-MEM-WORK"):
    repeat = {
        "schema": "274bot-perf-repeat-v1",
        "release": "0.3.0",
        "repeat_index": index,
        "started_monotonic_ns": start,
        "finished_monotonic_ns": end,
        "budget_id": budget_id,
        "n": 10 if budget_id.endswith(("IDLE", "WORK")) else 1,
        "identity": {
            "reference_id": "REF-LX-2C4G",
            "reference_kind": "REFERENCE",
            "storage_identity": "physical-dev-smr",
            "product": {
                "host_id": "product-guest",
                "physical_host_id": "product-node-a",
                "pid": 1234,
                "cgroup": "/product.slice/perf-run.service",
            },
            "engine": {
                "host_id": "engine-host",
                "physical_host_id": "engine-node-b",
                "pid": 4567,
                "cgroup": "/system.slice/engine.service",
                "cpuset_cpus": [2, 3],
                "cpu_max": "200000 100000",
                "memory_max_bytes": 4 * 1024**3,
                "memory_swap_max_bytes": 0,
                "network_path": "direct_lan",
                "revision": "289",
                "active_accounts": 10,
            },
        },
        "effective_limits": {
            "kernel": {
                "online_cpus": [0, 1],
                "proc_cpuinfo_count": 2,
                "nproc": 2,
                "affinity_cpus": [0, 1],
                "physical_memory_bytes": 4 * 1024**3,
                "mem_total_bytes": 4 * 1024**3 - 259313664,
                "kernel_reserved_bytes": 259313664,
                "runtime_parallelism": {
                    "product_available_parallelism": 2,
                    "v8_thread_pool_size": 2,
                    "worker_pool_size": 2,
                },
                "swap_total_bytes": 0,
            },
            "product_cgroup": {
                "path": "/product.slice/perf-run.service",
                "ancestors": [
                    {
                        "path": "/product.slice",
                        "cpuset_cpus": [0, 1],
                        "cpu_max": "max 100000",
                        "memory_max_bytes": 3 * 1024**3,
                        "memory_swap_max_bytes": 0,
                    }
                ],
                "effective": {
                    "cpuset_cpus": [0, 1],
                    "cpu_max": "max 100000",
                    "memory_max_bytes": 3 * 1024**3,
                    "memory_swap_max_bytes": 0,
                },
                "cpu_probe": {
                    "saturated": True,
                    "observed_parallelism": 2,
                    "effective_cpus": 2,
                },
                "memory_probe": {
                    "result": "oom-kill",
                    "oom_kill_delta": 1,
                    "peak_bytes": 3 * 1024**3 + 100_000,
                    "limit_bytes": 3 * 1024**3,
                },
            },
        },
        "storage": {
            "identity": "physical-dev-smr",
            "label": "physical-SMR-HDD",
            "class": "physical_slow_hdd",
            "device_id": "8:16",
            "file_roots": [
                {"root": "product-cache", "device_id": "8:16", "conditioned": True}
            ],
            "attribution": {
                "product_pid": 1234,
                "product_cgroup": "/product.slice/perf-run.service",
                "device_id": "8:16",
                "read_ops": 100,
                "read_bytes": 409600,
                "unconditioned_ops": 0,
                "unconditioned_bytes": 0,
                "files_matched": 12,
                "device_bypassed": False,
            },
            "cold_cache": {
                "eviction_proven": True,
                "staged_inputs_cached": False,
                "post_burst_read_ops": 100,
                "post_burst_read_bytes": 409600,
            },
        },
        "cost": {
            "process_rss_median_bytes": 500 * 1024**2,
            "process_rss_peak_bytes": 600 * 1024**2,
            "memory_limit_kill_count": 0,
            "process_cpu_seconds_per_wall_second_per_bot": 0.05,
            "idle_cpu_ms_per_bot_per_wall_second": 0.25,
            "qualification_elapsed_seconds": None,
        },
        "work": good_work(bot_count=10 if budget_id.endswith(("IDLE", "WORK")) else 1),
    }
    repeat["identity"]["build"] = {
        "product_revision": "product-revision",
        "client_revision": "client-revision",
        "content_revision": "content-revision",
        "pack_revision": "pack-revision",
        "generated_facts_decision": "included",
        "executable_hashes": {"product": "a" * 64, "engine": "b" * 64},
        "profile": "release",
        "rustflags": "",
    }
    accounts = [bot["account"] for bot in repeat["work"]["bots"]]
    repeat["identity"]["engine"]["account_census"] = {
        "complete": True,
        "samples": [
            {"observed_monotonic_ns": time, "accounts": accounts}
            for time in (start, end)
        ],
    }
    repeat["identity"]["engine"]["observed_cpu_seconds"] = 1.0
    repeat["identity"]["engine"]["peak_memory_bytes"] = 1024**3
    limits = repeat["effective_limits"]
    during = copy.deepcopy(limits)
    during["observed_monotonic_ns"] = (start + end) // 2
    limits["observed_monotonic_ns"] = start - 1
    limits["during"] = [during]
    return repeat


def good_series(budget_id="B-MEM-WORK"):
    repeats = [
        good_repeat(1, 100, 200, budget_id),
        good_repeat(2, 300, 400, budget_id),
        good_repeat(3, 500, 600, budget_id),
    ]
    if budget_id in {"B-START-WARM", "B-START-COLD"}:
        for repeat, seconds in zip(repeats, [4.0, 5.0, 6.0]):
            repeat["n"] = 1
            repeat["identity"]["engine"]["active_accounts"] = 1
            repeat["cost"]["qualification_elapsed_seconds"] = seconds
            repeat["startup"] = {
                "ingame_scene2": True,
                "stable_readiness_qualified": True,
                "milestone_attributed": True,
                "cache_state": "cold" if budget_id == "B-START-COLD" else "warm",
                "warm_marker_verified": budget_id == "B-START-WARM",
            }
    return {
        "schema": "274bot-perf-series-v1",
        "n": repeats[0]["n"],
        "release": "0.3.0",
        "budget_id": budget_id,
        "repeats": repeats,
    }


class WorkOracleTests(unittest.TestCase):
    def test_witnessed_content_work_passes_both_half_floors(self):
        result = perf_budget.score_work_oracle(good_work())
        self.assertEqual(result["status"], "PASS")
        self.assertEqual([half["minimum_pick_attempts"] for half in result["halves"]], [4, 4])
        self.assertEqual(result["attempts"], 8)

    def test_missing_named_w_field_is_invalid(self):
        work = good_work()
        del work["bots"][0]["ticks"][0]["world_members"]
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "INVALID")

    def test_missing_w_observation_schema_is_invalid(self):
        work = good_work()
        del work["schema"]
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "INVALID")

    def test_missing_recv_sequence_is_invalid(self):
        work = good_work()
        del work["bots"][0]["ticks"][0]["recv_seq"]
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "INVALID")

    def test_bank_tick_without_progress_fails(self):
        work = good_work()
        tick = work["bots"][0]["ticks"][9]
        tick["action"] = "bank"
        tick["bank_excursion_start"] = True
        tick["bank_interface_state"] = "open"
        tick["food_count"] = 4
        tick["food_count_before"] = 4
        tick["engine_inventory_refusal"] = False
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_bank_refusal_must_be_from_that_tick(self):
        work = good_work()
        tick = work["bots"][0]["ticks"][9]
        tick["action"] = "bank"
        tick["bank_excursion_start"] = True
        tick["food_count"] = 4
        tick["inventory_refusal_reason"] = None
        tick["engine_inventory_refusal"] = False
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_move_without_tile_change_or_wait_fails(self):
        work = good_work()
        tick = work["bots"][0]["ticks"][9]
        tick["action"] = "move"
        tick["frozen_target_id"] = "guard1"
        tick["transport_wait"] = None
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_move_to_changed_target_fails(self):
        work = good_work()
        ticks = work["bots"][0]["ticks"]
        ticks[8]["action"] = "move"
        ticks[8]["tile"] = [3201, 3200, 0]
        ticks[9]["frozen_target_id"] = "guard2"
        ticks[9]["action"] = "move"
        ticks[9]["tile"] = [3202, 3200, 0]
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_transport_wait_counts_only_when_pinned_counter_falls(self):
        work = good_work()
        tick = work["bots"][0]["ticks"][9]
        tick["guard_in_operable_range"] = False
        tick["action"] = "move"
        tick["transport_wait"] = {
            "content_step": "teleport-wait-1",
            "pinned": True,
            "remaining_before": 2,
            "remaining_after": 1,
        }
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS")
        self.assertEqual(result["halves"][0]["support_ticks"], 1)

    def test_lag_two_fails(self):
        work = good_work()
        work["bots"][0]["ticks"][3]["consume_seq"] = 2
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "FAIL")

    def test_attempt_floor_violation_fails(self):
        work = good_work()
        work["bots"][0]["attempt_witnesses"].pop()
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_half_floor_violation_is_invalid_engine_pacing(self):
        work = good_work()
        work["halves"][1]["emitted_ticks"] = 48
        work["bots"][0]["ticks"] = work["bots"][0]["ticks"][:98]
        work["bots"][0]["closing_emission"] = {
            "engine_tick": 98,
            "emit_seq": 99,
            "recv_seq": 99,
            "consume_seq": 98,
            "last_window_consumed": True,
        }
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "INVALID_ENGINE_PACING")

    def test_witness_must_be_exact_message_and_target(self):
        work = good_work()
        work["bots"][0]["attempt_witnesses"][0]["message"] = "You failed."
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_guard_range_uses_only_allowed_predicate_and_ids(self):
        work = good_work()
        work["bots"][0]["ticks"][10]["range_predicate"] = "processInteraction"
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "INVALID")
        work = good_work()
        work["bots"][0]["ticks"][10]["guard_id"] = "other_guard"
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "INVALID")

    def test_only_afk_event_is_an_allowed_handler_block(self):
        work = good_work()
        work["bots"][0]["ticks"][9]["handler_block"] = "unknown-modal"
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "INVALID")


class ReferenceAndAggregationTests(unittest.TestCase):
    def test_three_repeats_are_aggregated_in_sequential_order(self):
        series = perf_budget.aggregate_repeats(good_series()["repeats"])
        self.assertEqual(series["schema"], "274bot-perf-series-v1")
        self.assertEqual(len(series["repeats"]), 3)

    def test_aggregator_rejects_missing_or_overlapping_repeat(self):
        with self.assertRaises(perf_budget.InvalidEvidence):
            perf_budget.aggregate_repeats(good_series()["repeats"][:2])
        repeats = good_series()["repeats"]
        repeats[1]["started_monotonic_ns"] = 150
        with self.assertRaises(perf_budget.InvalidEvidence):
            perf_budget.aggregate_repeats(repeats)

    def test_effective_ref_lx_measurement_passes_report_only(self):
        result = perf_budget.check_series(good_series(), mode="report-only")
        self.assertEqual(result["overall"], "WITHIN_BUDGET")
        self.assertEqual(result["repeat_rows"][0]["status"], "VALID")

    def test_kernel_visibility_mismatch_is_invalid(self):
        series = good_series()
        series["repeats"][0]["effective_limits"]["kernel"]["online_cpus"] = list(range(8))
        result = perf_budget.check_series(series, mode="report-only")
        self.assertEqual(result["overall"], "INVALID")
        self.assertEqual(result["repeat_rows"][0]["status"], "INVALID")

    def test_ineffective_cgroup_probe_is_invalid(self):
        series = good_series()
        series["repeats"][0]["effective_limits"]["product_cgroup"]["memory_probe"]["oom_kill_delta"] = 0
        result = perf_budget.check_series(series, mode="report-only")
        self.assertEqual(result["overall"], "INVALID")

    def test_unconditioned_read_and_missing_attribution_are_invalid(self):
        series = good_series()
        series["repeats"][0]["storage"]["attribution"]["unconditioned_ops"] = 1
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")
        series = good_series()
        del series["repeats"][0]["storage"]["attribution"]
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")

    def test_same_host_engine_is_invalid(self):
        series = good_series()
        series["repeats"][0]["identity"]["engine"]["physical_host_id"] = "product-node-a"
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")

    def test_working_population_requires_all_ten_account_traces(self):
        series = good_series()
        series["repeats"][0]["work"]["bots"].pop()
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")

    def test_idle_work_requires_per_bot_settlement_and_population(self):
        series = good_series("B-MEM-IDLE")
        valid = perf_budget.check_series(series)
        self.assertEqual(valid["work_oracle"][0]["status"], "PASS")
        series["repeats"][0]["work"]["bots"][0].pop("closing_emission")
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")

    def test_idle_work_fails_when_any_account_loses_readiness(self):
        series = good_series("B-MEM-IDLE")
        series["repeats"][0]["work"]["bots"][0]["ticks"][0]["ready"] = False
        result = perf_budget.check_series(series)
        self.assertEqual(result["work_oracle"][0]["status"], "FAIL")

    def test_cgroup_standin_is_experiment_not_reference(self):
        series = good_series()
        repeat = series["repeats"][0]
        repeat["identity"]["storage_identity"] = "LX-CG38-v1"
        repeat["storage"]["identity"] = "LX-CG38-v1"
        repeat["storage"]["class"] = "cgroup_standin_experiment"
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")

    def test_report_only_does_not_gate_exceeded_budget_but_gate_does(self):
        series = good_series()
        for repeat in series["repeats"]:
            repeat["cost"]["process_rss_median_bytes"] = 700 * 1024**2
        report = perf_budget.check_series(series, mode="report-only")
        self.assertEqual(report["overall"], "BUDGET_EXCEEDED")
        self.assertEqual(report["exit_code"], 0)
        series["release"] = "0.3.1"
        for repeat in series["repeats"]:
            repeat["release"] = "0.3.1"
        gate = perf_budget.check_series(series, mode="gate")
        self.assertEqual(gate["overall"], "BUDGET_EXCEEDED")
        self.assertEqual(gate["exit_code"], 1)

    def test_030_cannot_enable_gate_mode(self):
        result = perf_budget.check_series(good_series(), mode="gate")
        self.assertEqual(result["overall"], "INVALID")

    def test_startup_requires_n1_and_uses_five_second_limit(self):
        series = good_series("B-START-WARM")
        result = perf_budget.check_series(series, mode="report-only")
        self.assertEqual(result["overall"], "WITHIN_BUDGET")
        for repeat in series["repeats"]:
            repeat["n"] = 10
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")

    def test_working_rss_uses_n10_fixed_population(self):
        series = good_series()
        for repeat in series["repeats"]:
            repeat["n"] = 1
        self.assertEqual(perf_budget.check_series(series)["overall"], "INVALID")


class ReadinessTests(unittest.TestCase):
    def test_missing_reference_rows_block_pt9(self):
        result = perf_budget.emit_readiness({})
        pt9 = result["consumers"]["PT9"]
        self.assertEqual(pt9["prerequisite_state"], "BLOCKED_MEASUREMENT")
        self.assertNotEqual(pt9["prerequisite_state"], "READY")

    def test_pt9_needs_both_three_repeat_attributed_startup_rows(self):
        evidence = {
            "reference_rows": {
                "B-START-WARM": {
                    "status": "WITHIN_BUDGET",
                    "reference_id": "REF-LX-2C4G",
                    "repeat_count": 3,
                    "readiness_attributed": True,
                },
                "B-START-COLD": {
                    "status": "INVALID",
                    "reference_id": "REF-LX-2C4G",
                    "repeat_count": 3,
                    "readiness_attributed": True,
                },
            }
        }
        self.assertEqual(
            perf_budget.emit_readiness(evidence)["consumers"]["PT9"]["prerequisite_state"],
            "BLOCKED_MEASUREMENT",
        )

    def test_pt9_exceeded_startup_activates_investigation(self):
        evidence = {
            "reference_rows": {
                name: {
                    "status": "BUDGET_EXCEEDED" if name.endswith("COLD") else "WITHIN_BUDGET",
                    "reference_id": "REF-LX-2C4G",
                    "repeat_count": 3,
                    "readiness_attributed": True,
                }
                for name in ("B-START-WARM", "B-START-COLD")
            }
        }
        pt9 = perf_budget.emit_readiness(evidence)["consumers"]["PT9"]
        self.assertEqual(pt9["prerequisite_state"], "READY")
        self.assertEqual(pt9["decision"], "INVESTIGATE")

    def test_pt9_both_within_budget_is_dormant(self):
        evidence = {
            "reference_rows": {
                name: {
                    "status": "WITHIN_BUDGET",
                    "reference_id": "REF-LX-2C4G",
                    "repeat_count": 3,
                    "readiness_attributed": True,
                }
                for name in ("B-START-WARM", "B-START-COLD")
            }
        }
        pt9 = perf_budget.emit_readiness(evidence)["consumers"]["PT9"]
        self.assertEqual(pt9["prerequisite_state"], "DORMANT")

    def test_pt6_needs_complete_coverage_and_positive_consumption(self):
        evidence = {
            "artifacts": {
                "entity_getters.json": {
                    "present": True,
                    "valid": True,
                    "value": {
                        "catalog_scripts": ["a", "b"],
                        "observations": [
                            {
                                "script": "a",
                                "bot": "alice",
                                "getter_family": "npc",
                                "count": 0,
                                "posted_generation": 10,
                                "consumed_game_tick": 1,
                                "coverage_complete": True,
                            },
                            {
                                "script": "b",
                                "bot": "alice",
                                "getter_family": "npc",
                                "count": 3,
                                "posted_generation": 11,
                                "consumed_game_tick": 2,
                                "coverage_complete": True,
                            },
                        ],
                        "positive_residual_opportunity": True,
                    },
                }
            }
        }
        pt6 = perf_budget.emit_readiness(evidence)["consumers"]["PT6"]
        self.assertEqual(pt6["prerequisite_state"], "READY")

    def test_pt6_missing_manifest_script_is_blocked(self):
        evidence = {
            "artifacts": {
                "entity_getters.json": {
                    "present": True,
                    "valid": True,
                    "value": {
                        "catalog_scripts": ["a", "b"],
                        "observations": [
                            {"script": "a", "coverage_complete": True, "consumed_ticks": 1, "calls": 1}
                        ],
                        "positive_residual_opportunity": True,
                    },
                }
            }
        }
        pt6 = perf_budget.emit_readiness(evidence)["consumers"]["PT6"]
        self.assertEqual(pt6["prerequisite_state"], "BLOCKED_MEASUREMENT")


def bank_trip(work, *, start=21, guard_in_range=False):
    ticks = work["bots"][0]["ticks"]
    tile = [3200, 3200, 0]
    phases = [
        ("move", 3, "closed", guard_in_range),
        ("move", 3, "closed", False),
        ("bank", 3, "open", False),
        ("bank", 22, "open", False),
        ("bank", 22, "closed", False),
        ("move", 22, "closed", False),
    ]
    ticks[start - 1].update(food_count=3, food_count_before=3, frozen_target_id="bank:main")
    for offset, (action, food, interface, in_range) in enumerate(phases):
        row = ticks[start + offset]
        if action == "move":
            tile = [tile[0] + 1, tile[1], 0]
        row.update(action=action, food_count=food, food_count_before=food,
                   bank_interface_state=interface, guard_in_operable_range=in_range,
                   bank_excursion_start=offset == 2, tile=list(tile),
                   frozen_target_id="bank:main" if offset < 5 else "guard1")
        if offset == 5:
            row["route_replan"] = {"reason": "target_changed", "previous_target_id": "bank:main",
                                   "origin_tile": ticks[start + offset - 1]["tile"]}


def eat_at(ticks, index, sequence=1):
    ticks[index].update(
        action="eat", hp=80, food_count_before=4, food_count=3,
        consumption_accepted=True, consumption_message="You eat the food.",
        consumption_message_source=perf_budget.CONSUMPTION_SOURCE,
        consumption_message_sequence=sequence, eat_delay_until_tick=index + 2,
        action_delay_until=index + 3,
    )
    for tick in ticks[index + 1:index + 3]:
        tick["eat_delay_until_tick"] = index + 2
        tick["action_delay_until"] = index + 3


class RoundTwoOracleTests(unittest.TestCase):
    def test_window_opens_during_an_accepted_eat_delay(self):
        work = good_work()
        bot = work["bots"][0]
        eat_at(bot["ticks"], 0)
        prior = bot["ticks"].pop(0)
        work["halves"][0].update(emitted_ticks=49, consumed_ticks=49)
        bot["pre_window"] = {"tick": prior, "accepted_eat": copy.deepcopy(prior)}
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS", result)
        self.assertEqual(result["halves"][0]["support_ticks"], 2)

    def test_unjustified_non_guard_route_fails(self):
        work = good_work()
        ticks = work["bots"][0]["ticks"]
        ticks[8]["frozen_target_id"] = "bank:main"
        ticks[9].update(action="move", frozen_target_id="bank:main",
                        guard_in_operable_range=False, tile=[3201, 3200, 0])
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_bank_excursion_guard_out_of_range(self):
        work = good_work()
        bank_trip(work)
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS", result)
        self.assertEqual(result["halves"][0]["support_ticks"], 6)

    def test_bank_walk_starts_in_guard_range(self):
        work = good_work()
        bank_trip(work, guard_in_range=True)
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "PASS")

    def test_due_at_last_tick_discharged_on_settlement(self):
        work = good_work()
        bot = work["bots"][0]
        bot["ticks"][-1].update(stunned_until=99, action_delay_until=99)
        event = copy.deepcopy(bot["attempt_witnesses"][-1])
        event.update(message_sequence=9, engine_tick=100)
        bot["attempt_witnesses"].append(event)
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS", result)
        self.assertEqual(result["attempts"], 8)
        self.assertEqual(result["halves"][1]["pick_attempts"], 4)

    def test_k_plus_two_does_not_discharge_due_tick(self):
        work = good_work()
        bot = work["bots"][0]
        bot["attempt_witnesses"][0]["engine_tick"] = 10
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_per_bot_halves_and_all_bot_summary(self):
        work = good_work(2)
        work["bots"][0]["ticks"][9].update(
            action="move", guard_in_operable_range=False, tile=[3201, 3200, 0])
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS", result)
        self.assertEqual([bot["halves"][0]["support_ticks"] for bot in result["bots"]], [1, 0])
        self.assertEqual(result["halves"][0]["support_ticks"], 1)
        self.assertEqual(result["halves"][0]["minimum_pick_attempts"], 8)
        self.assertEqual(result["halves"][0]["pick_attempts"], 8)
        self.assertEqual(result["halves"][0]["emitted_ticks"], 100)

    def test_unpinned_wait_on_valid_move(self):
        work = good_work()
        work["bots"][0]["ticks"][9].update(
            action="move", guard_in_operable_range=False, tile=[3201, 3200, 0],
            transport_wait={"pinned": False})
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "PASS")

    def test_window_opens_mid_route(self):
        work = good_work()
        bot = work["bots"][0]
        work["halves"][0].update(emitted_ticks=49, consumed_ticks=49)
        bot["ticks"].pop(0)
        prior = good_tick(0, None)
        prior.update(tile=[3199, 3200, 0])
        bot["pre_window"] = {"tick": prior}
        bot["ticks"][0].update(action="move", guard_in_operable_range=False)
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "PASS")

    def test_window_opens_mid_bank(self):
        work = good_work()
        bot = work["bots"][0]
        work["halves"][0].update(emitted_ticks=49, consumed_ticks=49)
        bot["ticks"].pop(0)
        prior = good_tick(0, None)
        prior.update(food_count=3, action="bank",
                     bank_excursion_start=True, bank_interface_state="opening")
        bot["pre_window"] = {"tick": prior, "bank_start": copy.deepcopy(prior)}
        bot["ticks"][0].update(action="bank", food_count=22, bank_interface_state="open",
                                guard_in_operable_range=False)
        bot["ticks"][1].update(action="bank", food_count=22, bank_interface_state="closed",
                                guard_in_operable_range=False)
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "PASS")

    def test_replan_requires_observed_target_or_collision_change(self):
        work = good_work()
        tick = work["bots"][0]["ticks"][9]
        tick.update(action="move", guard_in_operable_range=False, frozen_target_id="guard2",
                    tile=[3201, 3200, 0],
                    route_replan={"reason": "target_changed", "previous_target_id": "guard1",
                                  "origin_tile": [3200, 3200, 0]})
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "PASS")
        tick["route_replan"]["previous_target_id"] = "unobserved"
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_valid_eat_includes_action_delay_extension(self):
        work = good_work()
        eat_at(work["bots"][0]["ticks"], 21)
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS", result)
        self.assertEqual(result["halves"][0]["support_ticks"], 3)

    def test_eat_requires_inventory_message_and_new_sequence(self):
        for field, value in (("food_count", 4), ("consumption_message", None),
                             ("consumption_message_source", "wrong"),
                             ("consumption_message_sequence", None), ("hp", 100)):
            with self.subTest(field=field):
                work = good_work()
                eat_at(work["bots"][0]["ticks"], 21)
                work["bots"][0]["ticks"][21][field] = value
                self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")
        work = good_work()
        eat_at(work["bots"][0]["ticks"], 21)
        eat_at(work["bots"][0]["ticks"], 33)
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_eat_wait_carries_across_half_boundary(self):
        work = good_work()
        eat_at(work["bots"][0]["ticks"], 49)
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "PASS", result)
        self.assertEqual(result["support_ticks_per_half"], [1, 2])

    def test_one_of_ten_bots_starves(self):
        work = good_work(10)
        work["bots"][7]["attempt_witnesses"] = []
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "FAIL")
        self.assertTrue(any("bot-8" in failure for failure in result["failures"]))

    def test_50_39_0_is_invalid_workload(self):
        work = good_work()
        bot = work["bots"][0]
        bot["attempt_witnesses"] = []
        for half_start in (1, 51):
            for index in range(half_start, half_start + 39):
                bot["ticks"][index].update(
                    action="move", guard_in_operable_range=False,
                    transport_wait={"content_step": "pinned-step", "pinned": True,
                                    "remaining_before": 100 - index, "remaining_after": 99 - index})
        for tick in bot["ticks"]:
            tick["action_delay_until"] = 100
        bot["ticks"][40]["action_delay_until"] = 40
        bot["attempt_witnesses"] = [{
            "message_sequence": 1, "engine_tick": 40, "account": "alice",
            "target_id": "guard1", "message": MESSAGE, "message_source": MESSAGE_SOURCE}]
        result = perf_budget.score_work_oracle(work)
        self.assertEqual(result["status"], "INVALID_WORKLOAD", result)
        self.assertEqual(result["bots"][0]["halves"][1]["pick_attempts"], 0)

    def test_continuous_in_range_movement_fails(self):
        work = good_work()
        for index, tick in enumerate(work["bots"][0]["ticks"][1:], 1):
            tick.update(action="move", tile=[3200 + index, 3200, 0])
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "FAIL")

    def test_afk_event_is_accepted(self):
        work = good_work()
        work["bots"][0]["ticks"][9]["handler_block"] = "afk_event"
        self.assertEqual(perf_budget.score_work_oracle(work)["status"], "PASS")


class RoundTwoReferenceTests(unittest.TestCase):
    def test_missing_account_identity_is_invalid(self):
        series = good_series()
        del series["repeats"][0]["work"]["bots"][0]["account"]
        self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_idle_without_script_run_state_idle(self):
        series = good_series("B-MEM-IDLE")
        for repeat in series["repeats"]:
            for bot in repeat["work"]["bots"]:
                for tick in bot["ticks"]:
                    tick["run_state"] = "Idle"
        self.assertEqual(perf_budget.check_series(series)["work_oracle"][0]["status"], "PASS")

    def test_ssd_overlay_allowed_only_for_non_cold_budgets(self):
        for budget in perf_budget.BUDGETS:
            with self.subTest(budget=budget):
                series = good_series(budget)
                for repeat in series["repeats"]:
                    repeat["storage"]["class"] = "ssd_overlay"
                    del repeat["storage"]["cold_cache"]
                result = perf_budget.check_series(series)
                self.assertEqual(result["status"], "INVALID" if budget == "B-START-COLD"
                                 else "BUDGET_EXCEEDED" if budget == "B-MEM-IDLE" else "WITHIN_BUDGET", result)

    def test_staged_inputs_still_cached_is_invalid(self):
        series = good_series("B-START-COLD")
        series["repeats"][1]["storage"]["cold_cache"]["staged_inputs_cached"] = True
        self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_memory_kill_or_stall_in_one_repeat_cannot_hide_in_median(self):
        for kind in ("kill", "stall"):
            with self.subTest(kind=kind):
                series = good_series()
                if kind == "kill":
                    series["repeats"][1]["cost"]["memory_limit_kill_count"] = 1
                else:
                    series["repeats"][1]["work"]["bots"][3]["attempt_witnesses"] = []
                self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_mixed_builds_cannot_aggregate(self):
        for field, value in (("product_revision", "other"), ("profile", "debug"),
                             ("rustflags", "-C target-cpu=native"),
                             ("executable_hashes", {"product": "c" * 64, "engine": "b" * 64})):
            with self.subTest(field=field):
                series = good_series()
                series["repeats"][1]["identity"]["build"][field] = value
                self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_uniform_nonrelease_build_or_missing_hash_is_invalid(self):
        for field, value in (("profile", "debug"), ("rustflags", "-O"),
                             ("executable_hashes", {})):
            series = good_series()
            for repeat in series["repeats"]:
                repeat["identity"]["build"][field] = value
            self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_engine_reservation_bounds_and_timed_account_census(self):
        for field, value in (("cpuset_cpus", [2, 3, 4]), ("cpu_max", "max 100000"),
                             ("memory_max_bytes", 8 * 1024**3), ("memory_swap_max_bytes", 1),
                             ("account_census", {"complete": False, "samples": []})):
            series = good_series()
            series["repeats"][0]["identity"]["engine"][field] = value
            self.assertEqual(perf_budget.check_series(series)["status"], "INVALID", field)
        series = good_series()
        series["repeats"][0]["identity"]["engine"]["account_census"]["samples"][-1]["accounts"] = ["intruder"]
        self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_effective_limits_before_and_during_are_checked(self):
        for kind in ("missing", "changed", "outside"):
            series = good_series()
            limits = series["repeats"][0]["effective_limits"]
            if kind == "missing":
                del limits["during"]
            elif kind == "changed":
                limits["during"][0]["kernel"]["online_cpus"] = list(range(8))
            else:
                limits["during"][0]["observed_monotonic_ns"] = 201
            self.assertEqual(perf_budget.check_series(series)["status"], "INVALID", kind)

    def test_series_population_is_required_and_must_match(self):
        series = good_series()
        del series["n"]
        self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")
        series["n"] = 1
        self.assertEqual(perf_budget.check_series(series)["status"], "INVALID")

    def test_good_series_validates_against_published_schema(self):
        schema = json.loads(SCRIPT.with_name("schema-v1.json").read_text())
        try:
            import jsonschema
        except ImportError:
            required = schema["$defs"]["series"]["required"]
            self.assertTrue(set(required) <= good_series().keys())
            self.assertEqual(schema["$defs"]["series"]["properties"]["n"],
                             {"$ref": "#/$defs/positiveInteger"})
        else:
            for budget in perf_budget.BUDGETS:
                jsonschema.Draft202012Validator(schema).validate(good_series(budget))


class RoundTwoReadinessTests(unittest.TestCase):
    def test_pt6_missing_opportunity_is_blocked_not_dormant(self):
        artifact = {
            "catalog_scripts": ["thiever"],
            "observations": [{"script": "thiever", "bot": "alice", "getter_family": "npc",
                              "count": 0, "posted_generation": 1, "consumed_game_tick": 1,
                              "coverage_complete": True}],
        }
        evidence = {"artifacts": {"entity_getters.json": {"present": True, "valid": True,
                                                         "value": artifact}}}
        self.assertEqual(perf_budget.emit_readiness(evidence)["consumers"]["PT6"]["prerequisite_state"],
                         "BLOCKED_MEASUREMENT")
        artifact["positive_residual_opportunity"] = False
        self.assertEqual(perf_budget.emit_readiness(evidence)["consumers"]["PT6"]["prerequisite_state"],
                         "DORMANT")

    def test_pt2_pt3_schema_and_accounting_hooks_only(self):
        evidence = {"artifacts": {name: {"present": True, "valid": True}
                                 for name in ("harness_schema.json", "accounting_hooks", "v21-2")}}
        result = perf_budget.emit_readiness(evidence)["consumers"]
        self.assertEqual(result["PT2"]["prerequisite_state"], "READY")
        self.assertEqual(result["PT3"]["prerequisite_state"], "READY")

    def test_pt8b_does_not_require_r1_settled(self):
        owners = {"populations": [
            {"n": n, "valid_idle_ticks": True, "product_revision": "r", "pack_revision": "p",
             "owners": [{"owner": "snapshot", "retained_rust_bytes": n, "snapshot_owner": True}]}
            for n in (1, 10)], "ownership_observations": {
                "headless_complete": True, "render_attach_complete": True}}
        evidence = {"artifacts": {
            "idle_owners.json": {"present": True, "valid": True, "value": owners},
            "r2d_readiness": {"present": True, "valid": True, "value": {"status": "READY"}}}}
        result = perf_budget.emit_readiness(evidence)["consumers"]
        self.assertEqual(result["PT8b"]["prerequisite_state"], "READY")
        self.assertEqual(result["PT8a"]["prerequisite_state"], "BLOCKED_MEASUREMENT")

    def test_pt8b_invalid_owner_rows_never_name_r1_settled(self):
        owners = {"populations": [{"n": 1, "valid_idle_ticks": False, "owners": []}],
                  "ownership_observations": {"headless_complete": True, "render_attach_complete": True}}
        evidence = {"artifacts": {
            "idle_owners.json": {"present": True, "valid": True, "value": owners},
            "r2d_readiness": {"present": True, "valid": True, "value": {"status": "READY"}}}}
        result = perf_budget.emit_readiness(evidence)["consumers"]
        self.assertEqual(result["PT8b"]["prerequisite_state"], "BLOCKED_MEASUREMENT")
        self.assertNotIn("R1_SETTLED", result["PT8b"]["missing_artifacts"])
        self.assertIn("R1_SETTLED", result["PT8a"]["missing_artifacts"])


if __name__ == "__main__":
    unittest.main()
