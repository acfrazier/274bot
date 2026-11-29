import copy
import importlib.util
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
    return {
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


if __name__ == "__main__":
    unittest.main()
