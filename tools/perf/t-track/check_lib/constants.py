"""A10 benchmark class, entrypoint, and methodology constants."""

DESCRIPTION = "A10: three-run p99 gate with a measured clock-quantum allowance; no percentage allowance."

ENTRIES = (
    ("script", "slot::t_track_bench::t_track_core_microbenchmark"),
    ("script", "work_admission::t_track_bench::t_track_admission_microbenchmark"),
    ("host-play", "t_track_bench::t_track_work_service_microbenchmark"),
)
CLASSES = {
    "seat/owned-batch", "seat/foreground-filter-release", "seat/admit-revoke-taken-batch",
    "slot/mixed-dispatch", "admission/grant-release", "admission/jobs-saturated",
    "admission/bytes-saturated", "admission/handles-saturated",
    "work-service/admit-complete-release", "work-service/saturated-refusal",
    "work-service/contended-capacity",
}
DIAGNOSTIC_CLASSES = {"work-service/admit-complete-release", "work-service/contended-capacity"}
GATING_CLASSES = CLASSES - DIAGNOSTIC_CLASSES
if GATING_CLASSES | DIAGNOSTIC_CLASSES != CLASSES or GATING_CLASSES & DIAGNOSTIC_CLASSES:
    raise ValueError("class partition is inconsistent")
ROUNDS = 3
SAMPLES = 1000
SCHEMA = 3