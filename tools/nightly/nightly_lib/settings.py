"""Environment parsing, the pure helpers the nightly constants need, and the constants no module may read before the facade finishes.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
# about a minute at most). The update is opt-in: only NIGHTLY_SELF_UPDATE=1
# (set on the runner machines) updates. Anything else, including unset, keeps
# the old code. Only the runner checkout is ever touched: every git command
# below runs with -C at `repo`, the candidate is extracted under a temporary
# directory, and the re-exec runs the same script path again.
BRANCHES_REF = "origin/dev"
BRANCHES_REL = "tools/nightly/branches.conf"
SELF_UPDATE_ENV = "NIGHTLY_SELF_UPDATE"
SELF_UPDATE_DONE_ENV = "NIGHTLY_SELF_UPDATE_DONE"
SELF_UPDATE_FROM_ENV = "NIGHTLY_SELF_UPDATE_FROM"
RUNNER_COMMIT_ENV = "NIGHTLY_RUNNER_COMMIT"
SELF_UPDATE_INFO_ENV = "NIGHTLY_SELF_UPDATE_INFO"
# Set in the self-check subprocess: the updater's own tests skip when it is
# present, so a check never re-tests the updater recursively.
SELF_CHECK_ACTIVE_ENV = "NIGHTLY_SELF_CHECK_ACTIVE"
# The self-check runs the candidate's full test file.
# Linux and macOS finish in about a minute. Windows gets five minutes.
# A slower or hung check keeps the old code instead of the night.
SELF_UPDATE_TIMEOUT_S = 300 if run_nightly.IS_WINDOWS else 55
FETCH_TIMEOUT_S = 120
RUNNER_PY_FILES = ("run_nightly.py", "nightly-mac-guest.py", "latency_proxy.py")
# The packages those files import; the self-check compiles their modules too.
RUNNER_LIB_DIRS = ("nightly_lib", "mac_guest_lib", "latency_proxy_lib")
SELF_TEST_FILE = "test_run_nightly.py"


# One anonymous fetch of a single branch tip. 120 s bounds a stalled network
# without consuming a step deadline; there is no retry. A miss reports
# UNAVAILABLE and the next night tries again.
RS2B0T_FETCH_TIMEOUT_S = 120


def env_flag(name: str, default: bool) -> bool:
    return run_nightly.os.environ.get(name, "1" if default else "0") not in ("", "0", "false", "no")


def lockstep_source(root: Path) -> Path | None:
    """Accept a direct Engine-TS checkout or the nightly engine/content layout."""
    engine = root if (root / "src/app.ts").is_file() else root / "engine"
    world = engine / "src/engine/World.ts"
    if world.is_file() and "LOCKSTEP_SOCK" in world.read_text(encoding="utf-8"):
        return engine.resolve()
    return None


def revision_defaults(revision: str, windows: bool) -> dict:
    """The settings a game revision implies, before any specific override.

    289 is the production revision. Non-Windows jobs keep the established
    289 pack identity. Windows jobs use Engine B's rebuilt identity. Revision
    274 has a separate launch profile, cache directory (`unpack` instead of
    `unpack-289`), and run-folder suffix. It has no pinned CRC identity.
    """
    if revision not in ("274", "289"):
        raise ValueError(f"revision must be 274 or 289, got {revision!r}")
    suffix = "-windows" if windows else ""
    if revision != "289":
        suffix = f"-{revision}{suffix}"
    return {
        "profile": f"local-{revision}",
        "unpack_dir": "unpack-289" if revision == "289" else "unpack",
        "run_suffix": suffix,
        "engine_crc_sha256": (
            (run_nightly.ENGINE_B_289_CRC_SHA256 if windows else run_nightly.ENGINE_A_289_CRC_SHA256)
            if revision == "289" else ""),
    }


def job_defaults(job: str, windows: bool, revision: str, root: Path, mac: bool = False) -> dict:
    """Return engine and identity settings for the selected nightly job."""
    if job not in ("main", "quest"):
        raise ValueError(f"nightly job must be main or quest, got {job!r}")
    revision_config = run_nightly.revision_defaults(revision, windows)
    if windows:
        engine = {
            "host": "127.0.0.1",
            "game_port": 47594,
            "http_port": 3080,
            "label": "Engine B",
            "profile": revision_config["profile"],
            "pristine": root / "engine-pristine",
            "run": root / "engine-run",
        }
    elif job == "quest":
        engine = {
            "host": "127.0.0.1",
            "game_port": 44694,
            "http_port": 1180,
            "label": "Engine Q",
            "profile": "local-289q" if revision == "289" else revision_config["profile"],
            "pristine": root / "engine-q-pristine",
            "run": root / "engine-q-run",
        }
    else:
        engine = {
            "host": "127.0.0.1",
            "game_port": 44594,
            "http_port": 1080,
            "label": "Engine A",
            "profile": revision_config["profile"],
            "pristine": root / "engine-pristine",
            "run": root / "engine-run",
        }
    quest = job == "quest"
    platform_suffix = "-mac" if mac and not windows else ""
    return {
        **engine,
        "run_suffix": revision_config["run_suffix"] + platform_suffix + ("-quest" if quest else ""),
        "name_prefix": ("wq" if windows else "nq") if quest else ("nw" if windows else "nt"),
        "panel_name_prefix": ("wqp" if windows else "nqp") if quest else "np",
        "tick_ms": 300 if quest and not windows and revision == "289" else None,
    }


def load_timezone() -> ZoneInfo | None:
    """America/New_York. Windows CPython ships no tz database (no `tzdata`
    package in the nightly venv), so there, unless NIGHTLY_TZ is set, the
    host's own clock zone is used; the nightly host is set to Eastern time."""
    try:
        return run_nightly.ZoneInfo(run_nightly.os.environ.get("NIGHTLY_TZ", "America/New_York"))
    except run_nightly.ZoneInfoNotFoundError:
        if run_nightly.IS_WINDOWS and "NIGHTLY_TZ" not in run_nightly.os.environ:
            return None
        raise


def parse_cell_caps(text: str, defaults: dict) -> dict:
    """Parse a `cell=seconds,cell=seconds` override over the default caps."""
    caps = dict(defaults)
    for entry in text.split(","):
        entry = entry.strip()
        if not entry:
            continue
        name, sep, seconds = entry.partition("=")
        if not sep or not name.strip():
            raise ValueError(f"cell cap must be cell=seconds, got {entry!r}")
        try:
            value = int(seconds)
        except ValueError:
            raise ValueError(f"cell cap for {name.strip()!r} is not a whole number: {seconds!r}") from None
        if value <= 0:
            raise ValueError(f"cell cap for {name.strip()!r} must be positive, got {value}")
        caps[name.strip()] = value
    return caps


def parse_latency_bands(text: str) -> list[int]:
    """Parse a `50,100,150` list of RTT bands in ms. Empty text: lane off.

    A band is a round-trip time. The proxy delays each direction by half
    of it. The 999 ms cap keeps the band digits within the account-prefix
    budget (`latency_prefix`).
    """
    bands: list[int] = []
    for entry in text.split(","):
        entry = entry.strip()
        if not entry:
            continue
        try:
            value = int(entry)
        except ValueError:
            raise ValueError(f"latency band is not a whole number of ms: {entry!r}") from None
        if not 1 <= value <= 999:
            raise ValueError(f"latency band must be between 1 and 999 ms, got {value}")
        if value in bands:
            raise ValueError(f"latency band listed twice: {value}")
        bands.append(value)
    return bands


def effective_cell_caps() -> dict:
    """The caps this run enforces: a contract tree's caps under the operator overrides."""
    if run_nightly.TREE_CELL_CAPS_S:
        return {**run_nightly.TREE_CELL_CAPS_S, **run_nightly.OPERATOR_CELL_CAPS_S}
    return dict(run_nightly.CELL_CAPS_S)


QUESTER_PATH_CAP_S = 2800


def cell_cap_s(cell: str) -> int:
    """The outer cap for one cell: its effective cap, else the night's cap."""
    caps = run_nightly.effective_cell_caps()
    if cell in caps:
        return caps[cell]
    if run_nightly.quester_path_id(cell) is not None:
        return max(run_nightly.CELL_CAP_S, QUESTER_PATH_CAP_S)
    return run_nightly.CELL_CAP_S


def parse_engine_slots(raw: str, default_host: str = "127.0.0.1") -> list[tuple[str, int, int]]:
    """Parse comma-separated `game_port:http_port` or `host:game_port:http_port` slots."""
    text = raw.strip()
    if not text:
        return []
    slots: list[tuple[str, int, int]] = []
    seen: set[tuple[str, int, int]] = set()
    for item in text.split(","):
        token = item.strip()
        if not token:
            raise ValueError(f"empty engine slot entry in {raw!r}")
        parts = token.split(":")
        if len(parts) == 2:
            host, game_raw, http_raw = default_host, parts[0].strip(), parts[1].strip()
        elif len(parts) == 3:
            host, game_raw, http_raw = parts[0].strip(), parts[1].strip(), parts[2].strip()
        else:
            raise ValueError(f"invalid engine slot {token!r}; expected game:http or host:game:http")
        if not host:
            raise ValueError(f"empty host in engine slot {token!r}")
        try:
            game_p = int(game_raw)
            http_p = int(http_raw)
        except ValueError as error:
            raise ValueError(f"non-integer port in engine slot {token!r}") from error
        if not (1 <= game_p <= 65535 and 1 <= http_p <= 65535):
            raise ValueError(f"port out of range in engine slot {token!r}")
        slot = (host, game_p, http_p)
        if slot in seen:
            raise ValueError(f"duplicate engine slot {token!r}")
        seen.add(slot)
        slots.append(slot)
    return slots


def step_deadline(name: str, start: float) -> float:
    return min(start + run_nightly.STEP_DEADLINE_S[name], run_nightly._run_deadline)


def deadline_text(name: str) -> str:
    night = f", night {run_nightly.RUN_DEADLINE_S} s" if run_nightly.RUN_DEADLINE_S else ""
    return f"deadline (step {name} {run_nightly.STEP_DEADLINE_S[name]} s{night})"


def runs_root() -> Path:
    return run_nightly.Path(run_nightly.RUNS_ROOT_OVERRIDE) if run_nightly.RUNS_ROOT_OVERRIDE else run_nightly.ROOT / "runs"


def _os_release_name(path: Path) -> str | None:
    """The PRETTY_NAME from /etc/os-release, or None when absent."""
    if not path.is_file():
        return None
    for line in path.read_text().splitlines():
        if line.startswith("PRETTY_NAME="):
            return line.split("=", 1)[1].strip('"')
    return None


def platform_id() -> dict:
    os_name = run_nightly.platform.system().lower()
    machine = {"amd64": "x86_64", "arm64": "aarch64"}.get(run_nightly.platform.machine().lower(), run_nightly.platform.machine())
    pretty = os_name
    if run_nightly.IS_WINDOWS:
        pretty = f"Windows {run_nightly.platform.release()} ({run_nightly.platform.version()})"
    else:
        pretty = _os_release_name(run_nightly.Path("/etc/os-release")) or pretty
    return {
        "platform": f"{os_name}-{machine}",
        "os": pretty,
        "host": run_nightly.platform.node(),
    }


def night_of(moment: dt.datetime) -> dt.date:
    """The date of the most recent scheduled start at or before `moment`."""
    hour, minute = (int(part) for part in run_nightly.NIGHT_START.split(":"))
    start = moment.replace(hour=hour, minute=minute, second=0, microsecond=0)
    return (start if moment >= start else start - run_nightly.dt.timedelta(days=1)).date()


def run_dir_for(branch: str, commit: str, date: dt.date | None = None) -> Path:
    day = date or run_nightly.now().date()
    base = f"{day:%Y-%m-%d}-{run_nightly.slug(branch)}-{commit}{run_nightly.RUN_SUFFIX}"
    candidate = run_nightly.runs_root() / base
    attempt = 2
    while candidate.exists():
        candidate = run_nightly.runs_root() / f"{base}-r{attempt}"
        attempt += 1
    return candidate


def fmt_s(seconds: float | None) -> str:
    if seconds is None:
        return "-"
    seconds = int(round(seconds))
    hours, rest = divmod(seconds, 3600)
    minutes, secs = divmod(rest, 60)
    return f"{hours}h{minutes:02d}m{secs:02d}s" if hours else f"{minutes}m{secs:02d}s"


def started_marker(day: dt.date) -> Path:
    suffix = "-quest" if run_nightly.JOB == "quest" else ""
    return run_nightly.ROOT / "state" / f"started-{day:%Y-%m-%d}{suffix}"
