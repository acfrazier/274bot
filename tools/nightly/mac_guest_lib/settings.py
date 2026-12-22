"""Host configuration parsing and the guest engine slot mapping.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import os
import shutil
from pathlib import Path
from typing import Dict, List, Optional, Tuple

import nightly_mac_guest

def guest_engine_slot_mapping(raw: str) -> Tuple[str, str, int]:
    """Map host `game_port:http_port` engine slots to non-privileged guest reverse forwards.

    Returns `(guest_slots_csv, extra_forwards_csv, slot_count)`. HTTP ports below
    1024 are mapped to `http_port + 1000` inside the macOS guest so non-root sshd
    can bind every reverse forward cleanly.
    """
    text = raw.strip()
    if not text:
        return "", "", 0
    guest_slots: List[str] = []
    forwards: List[str] = []
    seen_guest_ports: set[int] = set()
    for item in text.split(","):
        token = item.strip()
        parts = token.split(":")
        if len(parts) != 2:
            raise nightly_mac_guest.NightlyError(
                f"NIGHTLY_MAC_ENGINE_SLOTS entry {token!r} must be game_port:http_port"
            )
        try:
            game_port = int(parts[0].strip())
            host_http = int(parts[1].strip())
        except ValueError as error:
            raise nightly_mac_guest.NightlyError(
                f"NIGHTLY_MAC_ENGINE_SLOTS entry {token!r} has a non-integer port"
            ) from error
        if not (1024 <= game_port <= 65535 and 1 <= host_http <= 65535):
            raise nightly_mac_guest.NightlyError(
                f"NIGHTLY_MAC_ENGINE_SLOTS entry {token!r} port out of range"
            )
        guest_http = host_http + 1000 if host_http < 1024 else host_http
        reserved = (1080, 1180, 44594, 44694)
        if (
            game_port == guest_http
            or game_port in reserved
            or guest_http in reserved
            or guest_http in seen_guest_ports
            or game_port in seen_guest_ports
        ):
            raise nightly_mac_guest.NightlyError(
                f"NIGHTLY_MAC_ENGINE_SLOTS entry {token!r} collides with another guest port"
            )
        seen_guest_ports.add(game_port)
        seen_guest_ports.add(guest_http)
        guest_slots.append(f"{game_port}:{guest_http}")
        forwards.append(f"{game_port}:{game_port}")
        forwards.append(f"{guest_http}:{host_http}")
    return ",".join(guest_slots), ",".join(forwards), len(guest_slots)



class Settings:
    REQUIRED = (
        "NIGHTLY_MAC_RUNNER", "NIGHTLY_MAC_ROOT", "NIGHTLY_MAC_RUNS",
        "NIGHTLY_MAC_CATALOG", "NIGHTLY_MAC_ENGINE_A",
        "NIGHTLY_MAC_QUIET_LOCK", "NIGHTLY_MAC_ISOHOME", "NIGHTLY_MAC_PYTHON",
        "NIGHTLY_MAC_VM_TOOL", "NIGHTLY_MAC_DISK_ROOT",
    )

    def __init__(self, values: Dict[str, str]):
        missing = [name for name in self.REQUIRED if not values.get(name)]
        if missing:
            raise nightly_mac_guest.NightlyError("missing host configuration: " + ", ".join(missing))
        self._init_core_paths(values)
        self._init_data_paths(values)
        self._init_plain_values(values)
        self._init_jobs(values)
        self._init_steps(values)
        self._init_filters(values)
        self._init_engine_slots(values)
        self._init_parallel(values)
        self._init_disk_floor(values)
        self.lock_dir = self.root / ".mac-nightly.lock"

    def _init_core_paths(self, values: Dict[str, str]) -> None:
        self.runner = Path(values["NIGHTLY_MAC_RUNNER"]).expanduser().resolve()
        self.root = Path(values["NIGHTLY_MAC_ROOT"]).expanduser()
        self.runs = Path(values["NIGHTLY_MAC_RUNS"]).expanduser()
        self.catalog = Path(values["NIGHTLY_MAC_CATALOG"]).expanduser().resolve()
        self.engine_a = Path(values["NIGHTLY_MAC_ENGINE_A"]).expanduser().resolve()
        self.lockstep = values.get("NIGHTLY_LOCKSTEP") == "1"
        patched = values.get("NIGHTLY_LOCKSTEP_ENGINE")
        self.lockstep_engine = Path(patched).expanduser().resolve() if self.lockstep and patched else None

    def _init_data_paths(self, values: Dict[str, str]) -> None:
        self.purged_data = Path(
            values.get("NIGHTLY_PURGED_DATA_DIR") or str(self.root / "purged-data")
        ).expanduser()
        self.game_data_274_engine = (
            Path(values["NIGHTLY_MAC_GAME_DATA_274_ENGINE"]).expanduser()
            if values.get("NIGHTLY_MAC_GAME_DATA_274_ENGINE") else None
        )
        self.game_data_274_content = (
            Path(values["NIGHTLY_MAC_GAME_DATA_274_CONTENT"]).expanduser()
            if values.get("NIGHTLY_MAC_GAME_DATA_274_CONTENT") else None
        )
        self.nav_snapshot = Path(
            values.get("NIGHTLY_MAC_NAV_SNAPSHOT") or str(self.root / "nav-snapshot")
        ).expanduser()
        self.nav_fixture = (
            Path(values["NIGHTLY_MAC_NAV_FIXTURE"]).expanduser()
            if values.get("NIGHTLY_MAC_NAV_FIXTURE") else None
        )
        self.multiway_csv = (
            Path(values["NIGHTLY_MAC_MULTIWAY_CSV"]).expanduser()
            if values.get("NIGHTLY_MAC_MULTIWAY_CSV") else None
        )
        self.frozen_catalog = (
            Path(values["NIGHTLY_MAC_FROZEN_CATALOG"]).expanduser().resolve()
            if values.get("NIGHTLY_MAC_FROZEN_CATALOG") else None
        )
        self.catalogs_root = (
            Path(values["NIGHTLY_MAC_CATALOGS_ROOT"]).expanduser()
            if values.get("NIGHTLY_MAC_CATALOGS_ROOT") else None
        )

    def _init_plain_values(self, values: Dict[str, str]) -> None:
        self.quiet_lock = Path(values["NIGHTLY_MAC_QUIET_LOCK"]).expanduser()
        self.isohome = Path(values["NIGHTLY_MAC_ISOHOME"]).expanduser().resolve()
        self.python = values["NIGHTLY_MAC_PYTHON"]
        self.vm_tool = Path(values["NIGHTLY_MAC_VM_TOOL"]).expanduser().resolve()
        self.source_repo = values.get("NIGHTLY_MAC_SOURCE_REPO", nightly_mac_guest.DEFAULT_SOURCE_REPO)
        self.base = values.get("NIGHTLY_MAC_BASE", nightly_mac_guest.DEFAULT_BASE)
        self.status = Path(values.get(
            "NIGHTLY_MAC_STATUS", str(self.runs / ".mac-nightly-running")
        )).expanduser()
        self.disk_root = Path(values["NIGHTLY_MAC_DISK_ROOT"]).expanduser()
        self.cutoff_local = nightly_mac_guest.parse_cutoff_local(values.get("NIGHTLY_MAC_CUTOFF_LOCAL"))
        self.all_in_guest = values.get("NIGHTLY_MAC_ALL_IN_GUEST", "0").lower() in (
            "1", "true", "yes",
        )

    def _init_jobs(self, values: Dict[str, str]) -> None:
        self.include_quests = values.get("NIGHTLY_INCLUDE_QUESTS") != "0"
        jobs = [job.strip() for job in values.get("NIGHTLY_MAC_JOBS", "main").split(",")]
        if (not jobs or any(not job for job in jobs) or len(set(jobs)) != len(jobs)
                or any(job not in ("main", "quest") for job in jobs)):
            raise nightly_mac_guest.NightlyError(
                "NIGHTLY_MAC_JOBS must be a comma-separated list of main and/or quest"
            )
        self.jobs = ("main",) if self.include_quests and "main" in jobs else tuple(jobs)
        self.engine_q = None
        if "quest" in self.jobs:
            if not values.get("NIGHTLY_MAC_ENGINE_Q"):
                raise nightly_mac_guest.NightlyError("missing host configuration: NIGHTLY_MAC_ENGINE_Q")
            self.engine_q = Path(values["NIGHTLY_MAC_ENGINE_Q"]).expanduser().resolve()

    def _init_steps(self, values: Dict[str, str]) -> None:
        steps_value = values.get("NIGHTLY_MAC_STEPS")
        self.steps: Optional[str] = None
        if steps_value is not None:
            steps = [step.strip() for step in steps_value.split(",")]
            if (not steps or any(not step for step in steps) or len(set(steps)) != len(steps)
                    or any(step not in ("lanes", "panel", "tui") for step in steps)):
                raise nightly_mac_guest.NightlyError(
                    "NIGHTLY_MAC_STEPS must be a comma-separated list of lanes, panel, or tui"
                )
            self.steps = ",".join(steps)

    def _init_filters(self, values: Dict[str, str]) -> None:
        self.lanes = values.get("NIGHTLY_MAC_LANES")
        if self.lanes is not None:
            self.lanes = self.lanes.strip()
            if not self.lanes:
                raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_LANES cannot be empty")
        self.cells = values.get("NIGHTLY_MAC_CELLS")
        if self.cells is not None:
            self.cells = self.cells.strip()
            if not self.cells:
                raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_CELLS cannot be empty")

    def _init_engine_slots(self, values: Dict[str, str]) -> None:
        self.engine_slots = (values.get("NIGHTLY_MAC_ENGINE_SLOTS") or "").strip()
        self.guest_engine_slots, self.extra_forwards, self.engine_slot_count = (
            nightly_mac_guest.guest_engine_slot_mapping(self.engine_slots) if self.engine_slots else ("", "", 0)
        )

    def _init_parallel(self, values: Dict[str, str]) -> None:
        self.parallel: Optional[int] = None
        parallel = values.get("NIGHTLY_MAC_PARALLEL") or values.get("NIGHTLY_PARALLEL")
        if parallel:
            try:
                self.parallel = int(parallel)
            except ValueError as error:
                raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_PARALLEL must be an integer") from error
            if self.parallel < 1:
                raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_PARALLEL must be at least 1")
        self.panel_parallel: Optional[int] = None
        if values.get("NIGHTLY_MAC_PANEL_PARALLEL"):
            try:
                self.panel_parallel = int(values["NIGHTLY_MAC_PANEL_PARALLEL"])
            except ValueError as error:
                raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_PANEL_PARALLEL must be an integer") from error
            if self.panel_parallel < 1:
                raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_PANEL_PARALLEL must be at least 1")

    def _init_disk_floor(self, values: Dict[str, str]) -> None:
        try:
            self.min_free_gib = int(values.get("NIGHTLY_MAC_MIN_FREE_GIB", str(nightly_mac_guest.MIN_FREE_GIB)))
        except ValueError as error:
            raise nightly_mac_guest.NightlyError("NIGHTLY_MAC_MIN_FREE_GIB must be an integer") from error
        if self.min_free_gib < nightly_mac_guest.MIN_FREE_GIB:
            raise nightly_mac_guest.NightlyError(f"NIGHTLY_MAC_MIN_FREE_GIB cannot be below {nightly_mac_guest.MIN_FREE_GIB}")
        self.min_free_bytes = self.min_free_gib * nightly_mac_guest.GIB

    @classmethod
    def from_environment(cls, env: Dict[str, str]) -> "Settings":
        return cls(env)

    def validate(self) -> None:
        if self.engine_q is not None:
            for name in ("engine/package-lock.json", "start-289q.sh"):
                if not (self.engine_q / name).is_file():
                    raise nightly_mac_guest.NightlyError(f"missing Engine Q input: {self.engine_q / name}")
        for path, label in (
            (self.runner / "tools/nightly/run_nightly.py", "nightly runner"),
            (self.runner / "tools/nightly/nightly-mac-guest.py", "Mac nightly controller"),
            (self.runner / "tools/nightly/branches.conf", "branch list"),
            (self.catalog, "catalog"),
            (self.engine_a / "engine/package-lock.json", "Engine A package lock"),
            (self.engine_a / "start-289.sh", "Engine A start script"),
            (self.root / "fixtures/inspect.fb", "nightly inspect fixture"),
            (self.isohome, "isohome helper"),
            (self.vm_tool, "mac_vm.py"),
        ):
            if not path.exists():
                raise nightly_mac_guest.NightlyError(f"missing {label}: {path}")
        self._validate_host_tools()

    def _validate_host_tools(self) -> None:
        if not self.isohome.is_file() or not os.access(str(self.isohome), os.X_OK):
            raise nightly_mac_guest.NightlyError(f"isohome helper is not an executable file: {self.isohome}")
        if not self.disk_root.is_dir():
            raise nightly_mac_guest.NightlyError(f"scratch volume is not mounted: {self.disk_root}")
        python_path = Path(self.python).expanduser()
        if python_path.is_absolute() and not python_path.is_file():
            raise nightly_mac_guest.NightlyError(f"host Python does not exist: {python_path}")
        if not python_path.is_absolute() and shutil.which(self.python) is None:
            raise nightly_mac_guest.NightlyError(f"host Python is not on PATH: {self.python}")
        if self.purged_data.exists() and not self.purged_data.is_dir():
            raise nightly_mac_guest.NightlyError(f"purged game-data input is not a directory: {self.purged_data}")
        for path, setting in (
            (self.game_data_274_engine, "NIGHTLY_MAC_GAME_DATA_274_ENGINE"),
            (self.game_data_274_content, "NIGHTLY_MAC_GAME_DATA_274_CONTENT"),
        ):
            if path is not None and not path.is_dir():
                raise nightly_mac_guest.NightlyError(f"{setting} is not a directory: {path}")

    def unavailable_inputs(self) -> Optional[str]:
        inputs = [
            (self.nav_snapshot, "NIGHTLY_MAC_NAV_SNAPSHOT", "directory"),
            (self.frozen_catalog, "NIGHTLY_MAC_FROZEN_CATALOG", "directory"),
            (self.catalogs_root, "NIGHTLY_MAC_CATALOGS_ROOT", "directory"),
            (self.multiway_csv, "NIGHTLY_MAC_MULTIWAY_CSV", "file"),
            (self.nav_fixture, "NIGHTLY_MAC_NAV_FIXTURE", "file"),
            (self.nav_fixture.with_suffix(".navflags") if self.nav_fixture else None,
             "NIGHTLY_MAC_NAV_FIXTURE flags", "file"),
        ]
        missing = [
            f"missing configured input {setting}: {path} (expected {kind})"
            for path, setting, kind in inputs
            if path is not None and not (path.is_dir() if kind == "directory" else path.is_file())
        ]
        return "; ".join(missing) or None
