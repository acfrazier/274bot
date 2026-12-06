"""Repository paths and shared constants used across the live-map modules."""
from __future__ import annotations

from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[3]
MAP_PATH = Path(__file__).resolve().parent.parent / "map.toml"
_CELL_NAME = re.compile(r"[A-Za-z0-9_.:-]+\Z")
UPSTREAM_CASES_PATH = Path(__file__).resolve().parent.parent / "upstream-cases.json"
UPSTREAM_CASES_RELATIVE_PATH = "tools/live-map/upstream-cases.json"
UPSTREAM_RUNNER_CELL = "host.upstream-e2e-adopted"
CLIENT_SUBMODULE_PATH = "vendor/fr-client-rust"

# These paths affect the shared ABI, Load runtime, or upstream test harness.
# Family-specific behavior remains mapped by upstream-cases.json.
UPSTREAM_SHARED_PATH_GLOBS = (
    "crates/script-js/compat-js/abi-contract.json",
    "crates/script-js/compat-js/abi-contract.cjs",
    "crates/script-js/compat-js/generate.cjs",
    "crates/script-js/schema/isolate.fbs",
    "crates/script-js/src/library/**",
    "crates/script-js/src/materialize/**",
    "crates/script-js/src/runtime/**",
    "crates/script-js/src/shim/**",
    "crates/script-js/src/wire/**",
    "crates/script-js/src/surface.rs",
    "crates/script/src/native/abi.rs",
    "crates/script/src/native/request.rs",
    "crates/script/src/slot.rs",
    "crates/script/src/slot/**",
    "crates/host-play/src/play_scripts.rs",
    "crates/host-play/src/script_runtime.rs",
    "crates/host-play/tests/upstream_e2e.rs",
    "crates/host-play/tests/upstream_e2e/**",
)