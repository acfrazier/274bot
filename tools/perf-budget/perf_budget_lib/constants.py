"""Schema identities, budget tables, and content citations for receipts."""

from __future__ import annotations

from typing import Any

REPEAT_SCHEMA = "274bot-perf-repeat-v1"
SERIES_SCHEMA = "274bot-perf-series-v1"
RESULT_SCHEMA = "274bot-perf-result-v1"
READINESS_SCHEMA = "274bot-perf-readiness-v1"
W_OBSERVATION_SCHEMA = "274bot-w-observation-v1"
F_OBSERVATION_SCHEMA = "274bot-f-observation-v1"
NS = 1_000_000_000
HEADED_REFERENCES = {"REF-GPU-4C8G": (4, 8 * 1024**3),
                     "REF-MAC-VM-2C8G": (2, 8 * 1024**3),
                     "REF-MAC": (10, 16 * 1024**3)}
HEADED_BUDGETS = {"B-FRAME", "B-CPU-HEADED"}
MIB = 1024 * 1024
GIB = 1024 * MIB

BUDGETS: dict[str, dict[str, Any]] = {
    "B-MEM-IDLE": {"population": 10, "kind": "rss", "limit_per_bot": 32 * MIB},
    "B-MEM-WORK": {"population": 10, "kind": "rss", "limit_per_bot": 64 * MIB},
    "B-START-WARM": {"population": 1, "kind": "startup", "limit_seconds": 5.0},
    "B-START-COLD": {"population": 1, "kind": "startup", "limit_seconds": 10.0},
    "B-CPU-WORK": {"population": 10, "kind": "cpu", "limit_ms_per_bot": 100.0},
    "B-FRAME": {"population": 10, "kind": "frame", "limit_ms": 8},
    "B-CPU-HEADED": {"population": 10, "kind": "headed_cpu"},
}
WORKING_BUDGETS = {"B-MEM-WORK", "B-CPU-WORK", "B-CPU-HEADED"}
IDLE_BUDGETS = {"B-MEM-IDLE"}
STARTUP_BUDGETS = {"B-START-WARM", "B-START-COLD"}
REFERENCE_ID = "REF-LX-2C4G"
REFERENCE_CPUS = 2
REFERENCE_PHYSICAL_BYTES = 4 * GIB
PRODUCT_MEMORY_BYTES = 3 * GIB
ALLOWED_GUARDS = {"guard1", "guard2", "ardougne_guard"}
ATTEMPT_MESSAGE = "You attempt to pick the guard's pocket."
ATTEMPT_SOURCE = "CONTENT/scripts/skill_thieving/scripts/thieving.rs2:4"
CONSUMPTION_SOURCE = (
    "CONTENT/scripts/player/scripts/consumption/effects/scripts/consume_effects.rs2:147-169"
)
RANGE_PREDICATE = "Player.inOperableDistance"