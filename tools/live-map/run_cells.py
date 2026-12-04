#!/usr/bin/env python3
"""Run live cells listed in map.toml.

The runner uses one worker by default. Pass ``--jobs N`` to run independent
cells concurrently. Each cell keeps its own evidence, cache, and account prefix.
"""
from __future__ import annotations

import argparse
import collections
import concurrent.futures
import datetime
import hashlib
import json
import math
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

try:
    import live_map
except ModuleNotFoundError:  # pragma: no cover - direct path use
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import live_map

RUNNER_DIR = Path(__file__).resolve().parent
DEFAULT_ENGINE_GAME_PORT = 44594
DEFAULT_ENGINE_HTTP_PORT = 1080
DEFAULT_QUEST_GAME_PORT = 44694
DEFAULT_QUEST_HTTP_PORT = 1180
_ENGINE_ENDPOINTS = {
    "ENGINE_A": (DEFAULT_ENGINE_GAME_PORT, DEFAULT_ENGINE_HTTP_PORT),
    "ENGINE_Q": (DEFAULT_QUEST_GAME_PORT, DEFAULT_QUEST_HTTP_PORT),
    "ENGINE_B": (45594, 2080),
    "ENGINE_L": (47594, 3080),
}
DEFAULT_PASSES = 3
_PREFIX_ALPHABET = "0123456789abcdefghijklmnopqrstuvwxyz"
_PREFIX_LENGTH = 3
_PREFIX_SPACE = len(_PREFIX_ALPHABET) ** _PREFIX_LENGTH
_PINNED_PREFIX_CELLS = {
    "host.gatherer-park-relog": "gsh",
    "host.gatherer-park-resume": "gsh",
    "host.gatherer-tool-buy-axe-wear": "gsh",
    "host.gatherer-tool-buy-harpoon": "gsh",
    "host.gatherer-tool-buy-no-coins": "gsh",
    "host.grinch-cross-region-return": "gr25",
    "host.prereq-phoenix-kitchen": "npr2",
}
_EXCLUSIVE_CELLS = frozenset(
    {
        "host.upstream-e2e-adopted",
        "host.interference-377-measured-live",
    }
)
_CARGO_VALUE_OPTIONS = frozenset(
    {
        "-p",
        "--package",
        "-F",
        "--features",
        "--test",
        "--bin",
        "--example",
        "--bench",
        "--profile",
        "--target",
        "--target-dir",
        "--manifest-path",
        "--config",
        "--exclude",
        "--color",
        "--message-format",
    }
)
_CARGO_FLAG_OPTIONS = frozenset(
    {
        "--locked",
        "--frozen",
        "--offline",
        "--release",
        "--all-features",
        "--no-default-features",
        "--workspace",
        "--tests",
        "--benches",
        "--examples",
        "--bins",
        "--lib",
    }
)


@dataclass(frozen=True)
class RunResult:
    cell: str
    passed_pass: int
    exit_code: int
    duration_seconds: int
    log_path: Path
    receipt_path: Path
    command: str
    start_utc: str
    end_utc: str
    upstream_results: tuple["UpstreamCaseResult", ...] = ()


@dataclass(frozen=True)
class UpstreamCaseResult:
    id: str
    verdict: str
    gate_class: str
    reason: str
    seconds: float
    classification: str | None


def _port(value: str, label: str) -> int:
    try:
        number = int(value, 10)
    except ValueError:
        raise argparse.ArgumentTypeError(f"{label} must be a port number, got {value!r}")
    if not 1 <= number <= 65535:
        raise argparse.ArgumentTypeError(f"{label} must be 1-65535, got {value!r}")
    return number


def _prefix_type(value: str) -> str:
    if not 1 <= len(value) <= 4:
        raise argparse.ArgumentTypeError(
            f"--prefix must be 1-4 characters, got {value!r}"
        )
    return value


def _passes_type(value: str) -> int:
    try:
        number = int(value, 10)
    except ValueError:
        raise argparse.ArgumentTypeError(f"--passes must be an integer, got {value!r}")
    if number < 1:
        raise argparse.ArgumentTypeError(f"--passes must be at least 1, got {value!r}")
    return number


def _jobs_type(value: str) -> int:
    try:
        number = int(value, 10)
    except ValueError:
        raise argparse.ArgumentTypeError(f"--jobs must be an integer, got {value!r}")
    if number < 1:
        raise argparse.ArgumentTypeError(f"--jobs must be at least 1, got {value!r}")
    return number


def _literal_env_assignment(command: str, name: str) -> str | None:
    for token in shlex.split(command):
        if not token.startswith(f"{name}="):
            continue
        value = token.split("=", 1)[1]
        if "$" not in value:
            return value
    return None


def _derived_prefix(seed: str, cell_name: str, role: str, used: set[str]) -> str:
    used_keys = {value.casefold() for value in used}
    for attempt in range(_PREFIX_SPACE):
        material = f"{seed}\0{cell_name}\0{role}\0{attempt}".encode("utf-8")
        value = int.from_bytes(hashlib.sha256(material).digest()[:8], "big")
        candidate_chars = ["0"] * _PREFIX_LENGTH
        for index in range(_PREFIX_LENGTH - 1, -1, -1):
            candidate_chars[index] = _PREFIX_ALPHABET[value % len(_PREFIX_ALPHABET)]
            value //= len(_PREFIX_ALPHABET)
        candidate = "".join(candidate_chars)
        candidate_key = candidate.casefold()
        if candidate_key not in used_keys:
            used.add(candidate)
            return candidate
    raise live_map.MapError("run-cells: could not allocate a unique live name prefix")


def _cell_prefixes(
    cells: list[live_map.Cell],
    prefix: str,
    partner_prefix: str | None,
    jobs: int,
) -> list[tuple[str, str | None]]:
    partner_seed = partner_prefix or os.environ.get("BOT_LIVE_PARTNER_NAME_PREFIX")
    if jobs == 1:
        return [
            (
                _literal_env_assignment(cell.command, "BOT_LIVE_NAME_PREFIX") or prefix,
                _literal_env_assignment(
                    cell.command, "BOT_LIVE_PARTNER_NAME_PREFIX"
                )
                or partner_seed,
            )
            for cell in cells
        ]
    if len(cells) == 1:
        cell = cells[0]
        primary = _literal_env_assignment(cell.command, "BOT_LIVE_NAME_PREFIX")
        if primary is None:
            primary = _PINNED_PREFIX_CELLS.get(cell.name, prefix)
        partner = _literal_env_assignment(
            cell.command, "BOT_LIVE_PARTNER_NAME_PREFIX"
        ) or partner_seed
        return [(primary, partner)]

    used = {prefix}
    used.update(_PINNED_PREFIX_CELLS.values())
    if partner_seed:
        used.add(partner_seed)
    fixed: list[tuple[str | None, str | None]] = []
    for cell in cells:
        primary = _literal_env_assignment(cell.command, "BOT_LIVE_NAME_PREFIX")
        if primary is None:
            primary = _PINNED_PREFIX_CELLS.get(cell.name)
        partner = _literal_env_assignment(
            cell.command, "BOT_LIVE_PARTNER_NAME_PREFIX"
        )
        fixed.append((primary, partner))
        if primary is not None:
            used.add(primary)
        if partner is not None:
            used.add(partner)

    assignments = []
    for cell, (fixed_primary, fixed_partner) in zip(cells, fixed):
        if fixed_primary is not None:
            primary = fixed_primary
        else:
            primary = _derived_prefix(prefix, cell.name, "primary", used)
        if "BOT_LIVE_PARTNER_NAME_PREFIX" in cell.command and partner_seed:
            partner = fixed_partner or _derived_prefix(
                partner_seed, cell.name, "partner", used
            )
        else:
            partner = fixed_partner
        assignments.append((primary, partner))
    return assignments


def is_exclusive_cell(cell: live_map.Cell) -> bool:
    if cell.name in _EXCLUSIVE_CELLS or cell.name in _PINNED_PREFIX_CELLS:
        return True
    if _literal_env_assignment(cell.command, "BOT_LIVE_NAME_PREFIX") is not None:
        return True
    if _literal_env_assignment(
        cell.command, "BOT_LIVE_PARTNER_NAME_PREFIX"
    ) is not None:
        return True
    return bool(
        is_quest_cell(cell.command)
        and (
            os.environ.get("QUESTER_LIVE_ACCOUNT")
            or "QUESTER_LIVE_ACCOUNT=" in cell.command
        )
    )


def _cell_priority(cell: live_map.Cell) -> int:
    name = cell.name.lower()
    command = cell.command.lower()
    if is_exclusive_cell(cell):
        return 0
    if (
        is_quest_cell(cell.command)
        or "upstream" in name
        or "bot_live_partner_name_prefix" in command
        or any(marker in name for marker in ("pair", "trade", "duel", "cohort", "burst"))
        or "cargo run --release" in command
    ):
        return 1
    if "live=1" in command:
        return 2
    return 3


def _cargo_test_build_key(args: list[str]) -> tuple[str, ...]:
    options: list[str] = []
    features: set[str] = set()
    index = 0
    while index < len(args):
        argument = args[index]
        if argument == "--":
            break
        if argument in {"-F", "--features"}:
            if index + 1 < len(args):
                features.update(
                    part for part in re.split(r"[\s,]+", args[index + 1]) if part
                )
            index += 2
            continue
        if argument.startswith("--features="):
            features.update(
                part
                for part in re.split(r"[\s,]+", argument.split("=", 1)[1])
                if part
            )
            index += 1
            continue
        if argument.startswith("-F") and argument != "-F":
            features.update(
                part for part in re.split(r"[\s,]+", argument[2:]) if part
            )
            index += 1
            continue
        if argument in _CARGO_FLAG_OPTIONS:
            options.append(argument)
            index += 1
            continue
        if argument in _CARGO_VALUE_OPTIONS:
            options.append(argument)
            if index + 1 < len(args):
                options.append(args[index + 1])
            index += 2
            continue
        if argument.startswith("-"):
            options.append(argument)
        index += 1
    if features:
        options.append("features=" + ",".join(sorted(features)))
    return tuple(options)


def _cargo_test_precompile(command: str) -> tuple[tuple[str, ...], str] | None:
    if any(character in command for character in ";&|<>()'`\n\r"):
        return None
    try:
        tokens = shlex.split(command)
    except ValueError:
        return None
    prefix_index = 0
    while prefix_index < len(tokens) and re.fullmatch(
        r"[A-Za-z_][A-Za-z0-9_]*=.*", tokens[prefix_index]
    ):
        prefix_index += 1
    if prefix_index < len(tokens) and tokens[prefix_index] == "${ISOHOME:?}":
        prefix_index += 1
    if prefix_index < len(tokens) and tokens[prefix_index] == "nice":
        prefix_index += 1
        if prefix_index < len(tokens) and tokens[prefix_index] == "-n":
            if (
                prefix_index + 1 >= len(tokens)
                or re.fullmatch(r"-?\d+", tokens[prefix_index + 1]) is None
            ):
                return None
            prefix_index += 2
        elif prefix_index < len(tokens) and tokens[prefix_index].startswith("-n"):
            if re.fullmatch(r"-n-?\d+", tokens[prefix_index]) is None:
                return None
            prefix_index += 1
    if tokens[prefix_index : prefix_index + 2] != ["cargo", "test"]:
        return None
    match = re.search(r"\bcargo\s+test(?=\s|$)", command)
    if match is None:
        return None
    cargo_args = tokens[prefix_index + 2 :]
    if "--no-run" in cargo_args:
        return None
    return _cargo_test_build_key(cargo_args), (
        command[: match.end()] + " --no-run" + command[match.end() :]
    )


def _tail_file(path: Path, max_lines: int = 80) -> str:
    try:
        with path.open(encoding="utf-8", errors="replace") as stream:
            lines = collections.deque(stream, maxlen=max_lines)
    except OSError as error:
        return f"(could not read precompile log: {error})"
    return "".join(lines).rstrip()


def _precompile_failure_message(path: Path, detail: str) -> str:
    return (
        f"Cargo precompile failed: {detail}; full log: {path}\n"
        f"Last 80 precompile log lines:\n{_tail_file(path)}"
    )

class _CellExecutionGate:
    def __init__(self) -> None:
        self._condition = threading.Condition()
        self._active = 0
        self._exclusive_active = False
        self._waiting_exclusive = 0
        self._cancelled = False

    def cancel(self) -> None:
        with self._condition:
            self._cancelled = True
            self._condition.notify_all()

    def run(
        self, operation: Callable[[], list[RunResult]], *, exclusive: bool
    ) -> list[RunResult]:
        with self._condition:
            if self._cancelled:
                raise concurrent.futures.CancelledError()
            if exclusive:
                self._waiting_exclusive += 1
                try:
                    while self._active or self._exclusive_active:
                        if self._cancelled:
                            raise concurrent.futures.CancelledError()
                        self._condition.wait()
                    if self._cancelled:
                        raise concurrent.futures.CancelledError()
                    self._exclusive_active = True
                finally:
                    self._waiting_exclusive -= 1
            else:
                while self._exclusive_active or self._waiting_exclusive:
                    if self._cancelled:
                        raise concurrent.futures.CancelledError()
                    self._condition.wait()
                if self._cancelled:
                    raise concurrent.futures.CancelledError()
                self._active += 1
        try:
            return operation()
        finally:
            with self._condition:
                if exclusive:
                    self._exclusive_active = False
                else:
                    self._active -= 1
                self._condition.notify_all()


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, help="Lab clone path that runs the cells.")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--cells", help="Comma-separated cell ids from map.toml.")
    group.add_argument("--diff", metavar="BASE..HEAD", help="Git range listed by live_map.")
    parser.add_argument("--prefix", required=True, type=_prefix_type,
                        help="Bot live name prefix, 1-4 characters (3 is the lab convention).")
    parser.add_argument("--evidence", required=True, help="Evidence directory that receives receipts.")
    parser.add_argument("--passes", type=_passes_type, default=DEFAULT_PASSES,
                        help=f"Passes per cell (default {DEFAULT_PASSES}).")
    parser.add_argument(
        "--jobs",
        type=_jobs_type,
        default=1,
        help="Maximum concurrent cell workers (default 1).",
    )
    parser.add_argument("--engine-game-port", type=lambda v: _port(v, "--engine-game-port"),
                        default=DEFAULT_ENGINE_GAME_PORT)
    parser.add_argument("--engine-http-port", type=lambda v: _port(v, "--engine-http-port"),
                        default=DEFAULT_ENGINE_HTTP_PORT)
    parser.add_argument("--quest-game-port", type=lambda v: _port(v, "--quest-game-port"),
                        default=DEFAULT_QUEST_GAME_PORT)
    parser.add_argument("--quest-http-port", type=lambda v: _port(v, "--quest-http-port"),
                        default=DEFAULT_QUEST_HTTP_PORT)
    parser.add_argument("--catalog-root", default=None,
                        help="Local rs2b0t checkout root. Required when a selected cell uses ${CATALOG_ROOT}.")
    parser.add_argument("--unpack-source", default=None,
                        help="Revision decoded unpack directory copied to panel-home/.274bot/unpack-289. Required when a selected cell uses ${PANEL_LIVE_HOME}.")
    parser.add_argument("--partner-prefix", default=None,
                        help="Second account's name prefix, 1-4 characters and different from --prefix. Required when a selected cell uses ${BOT_LIVE_PARTNER_NAME_PREFIX} (the BOT_LIVE_PARTNER_NAME_PREFIX variable is read when the flag is absent).")
    parser.add_argument("--dry-run", action="store_true",
                        help="Print each resolved command and engine environment as JSON without running cells.")
    return parser


def parse_run_args(argv: list[str] | None = None) -> argparse.Namespace:
    return build_parser().parse_args(argv)


def is_quest_cell(cell_command: str) -> bool:
    return (
        "ENGINE_Q_DIR" in cell_command
        or re.search(rf"\bWORLD_GAME_PORT={DEFAULT_QUEST_GAME_PORT}\b", cell_command)
        is not None
        or re.search(rf"\bWORLD_HTTP_PORT={DEFAULT_QUEST_HTTP_PORT}\b", cell_command)
        is not None
        or re.search(rf"--port[ =]{DEFAULT_QUEST_GAME_PORT}\b", cell_command)
        is not None
        or re.search(rf"--http-port[ =]{DEFAULT_QUEST_HTTP_PORT}\b", cell_command)
        is not None
    )


def _explicit_command_port(command: str, variable: str, flag: str) -> int | None:
    match = re.search(rf"\b{variable}=(\d+)\b", command)
    if match is None:
        match = re.search(rf"--{flag}[ =](\d+)\b", command)
    return _port(match.group(1), variable) if match is not None else None


def cell_engine_ports(
    cell_command: str,
    engine_game_port: int,
    engine_http_port: int,
    quest_game_port: int,
    quest_http_port: int,
) -> tuple[bool, int, int]:
    quest = is_quest_cell(cell_command)
    game_port = quest_game_port if quest else engine_game_port
    http_port = quest_http_port if quest else engine_http_port
    if quest:
        game_port = _explicit_command_port(cell_command, "WORLD_GAME_PORT", "port") or game_port
        http_port = _explicit_command_port(cell_command, "WORLD_HTTP_PORT", "http-port") or http_port
    return quest, game_port, http_port


def reject_tick_override(cell_name: str, cell_command: str) -> None:
    if "QUESTER_TICK_MS=" not in cell_command:
        return
    raise live_map.MapError(
        f"run-cells: refusing cell {cell_name!r}: its command sets QUESTER_TICK_MS. "
        "Engine Q stays at 300 ms permanently. "
        "The quest campaign keeps that rate. "
        "::speed changes the world tick rate for every bot. "
        "Remove QUESTER_TICK_MS from the map command."
    )


def ensure_no_tick_override(cells: list[live_map.Cell]) -> None:
    for cell in cells:
        reject_tick_override(cell.name, cell.command)


def needs_catalog_root(cells: list[live_map.Cell]) -> bool:
    return any("CATALOG_ROOT" in cell.command for cell in cells)


def ensure_catalog_root(cells: list[live_map.Cell], catalog_root: str | None) -> str | None:
    if not needs_catalog_root(cells):
        return catalog_root
    catalog_root = catalog_root or os.environ.get("CATALOG_ROOT")
    if not catalog_root:
        names = ", ".join(cell.name for cell in cells if "CATALOG_ROOT" in cell.command)
        raise live_map.MapError(
            f"run-cells: refusing cells [{names}]: a selected cell uses ${{CATALOG_ROOT}}. "
            "Pass --catalog-root <path> or set CATALOG_ROOT in local lab.env."
        )
    if not Path(catalog_root).is_dir():
        raise live_map.MapError(
            f"run-cells: catalog root is not a directory: {catalog_root}"
        )
    return catalog_root


def needs_panel_cache(cells: list[live_map.Cell]) -> bool:
    return any("PANEL_LIVE_HOME" in cell.command for cell in cells)


def ensure_unpack_source(cells: list[live_map.Cell], unpack_source: str | None) -> str | None:
    if not needs_panel_cache(cells):
        return unpack_source
    unpack_source = unpack_source or os.environ.get("NAV_SNAPSHOT_ROOT_289")
    if not unpack_source:
        names = ", ".join(cell.name for cell in cells if "PANEL_LIVE_HOME" in cell.command)
        raise live_map.MapError(
            f"run-cells: refusing cells [{names}]: a selected cell stages panel-home/.274bot/unpack-289. "
            "Pass --unpack-source <path> or set NAV_SNAPSHOT_ROOT_289 in local lab.env."
        )
    if not Path(unpack_source).is_dir():
        raise live_map.MapError(
            f"run-cells: unpack source is not a directory: {unpack_source}"
        )
    return unpack_source


def needs_partner_prefix(cells: list[live_map.Cell]) -> bool:
    return any("BOT_LIVE_PARTNER_NAME_PREFIX" in cell.command for cell in cells)


def ensure_partner_prefix(
    cells: list[live_map.Cell], partner_prefix: str | None, prefix: str
) -> str | None:
    """The second account's name prefix, for cells that run two real accounts."""
    if not needs_partner_prefix(cells):
        return partner_prefix
    partner_prefix = partner_prefix or os.environ.get("BOT_LIVE_PARTNER_NAME_PREFIX")
    if not partner_prefix:
        names = ", ".join(
            cell.name for cell in cells if "BOT_LIVE_PARTNER_NAME_PREFIX" in cell.command
        )
        raise live_map.MapError(
            f"run-cells: refusing cells [{names}]: a selected cell runs two accounts. "
            "Pass --partner-prefix <1-4 characters>, different from --prefix."
        )
    if not 1 <= len(partner_prefix) <= 4:
        raise live_map.MapError(
            f"run-cells: the partner prefix must be 1-4 characters, got {partner_prefix!r}"
        )
    if partner_prefix == prefix:
        raise live_map.MapError("run-cells: the partner prefix must differ from --prefix")
    return partner_prefix


def hash_unpack_source(source: Path) -> str:
    digest = hashlib.sha256()
    names: list[str] = []
    for root, dirs, files in os.walk(source):
        dirs.sort()
        for name in sorted(files):
            full = Path(root) / name
            try:
                stat = full.stat()
            except OSError:
                continue
            relative = full.relative_to(source).as_posix()
            names.append(relative)
            digest.update(relative.encode("utf-8"))
            digest.update(str(stat.st_size).encode("utf-8"))
    digest.update(str(len(names)).encode("utf-8"))
    return digest.hexdigest()[:16]


def stage_panel_unpack(panel_home: Path, unpack_source: str) -> str:
    source = Path(unpack_source)
    if not source.is_dir():
        raise live_map.MapError(
            f"run-cells: --unpack-source is not a directory: {unpack_source}"
        )
    dest = panel_home / ".274bot" / "unpack-289"
    if dest.is_symlink() or dest.is_file():
        raise live_map.MapError(
            f"run-cells: refusing to stage over non-directory: {dest}"
        )
    if dest.is_dir() and any(dest.iterdir()):
        return f"{unpack_source}#{hash_unpack_source(source)}"
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(source, dest, symlinks=False, dirs_exist_ok=True)
    if dest.is_symlink():
        raise live_map.MapError(f"run-cells: staged unpack is a symlink: {dest}")
    return f"{unpack_source}#{hash_unpack_source(source)}"

_PORT_ENV_RE = re.compile(r"([A-Z][A-Z0-9_]*_GAME_PORT=)\d+")
_HTTP_ENV_RE = re.compile(r"([A-Z][A-Z0-9_]*_HTTP_PORT=)\d+")
_PORT_FLAG_RE = re.compile(r"(--port[ =])\d+")
_HTTP_FLAG_RE = re.compile(r"(--http-port[ =])\d+")


def apply_ports(command: str, game_port: int, http_port: int) -> str:
    command = _PORT_ENV_RE.sub(rf"\g<1>{game_port}", command)
    command = _HTTP_ENV_RE.sub(rf"\g<1>{http_port}", command)
    command = _PORT_FLAG_RE.sub(rf"\g<1>{game_port}", command)
    command = _HTTP_FLAG_RE.sub(rf"\g<1>{http_port}", command)
    return command


def _first_existing(candidates: list[str | None], want_file: bool) -> str | None:
    for candidate in candidates:
        if not candidate:
            continue
        path = Path(candidate)
        if not path.is_absolute():
            continue
        if want_file and path.is_file():
            return str(path)
        if not want_file and path.is_dir():
            return str(path)
    return None


def _local_data_nav(repo: Path, revision: str, name: str) -> str | None:
    """The pack or flags that `tools/local-data/build.py` wrote for a revision."""
    path = repo / "target" / "local-data" / "nav" / revision / name
    return str(path) if path.is_file() else None


def host_defaults(repo: Path) -> dict[str, str]:
    # The nav pack is the repository's own build output. The stored v17 and v18
    # reference packs are refused by the current reader.
    defaults: dict[str, str] = {}
    isohome = _first_existing([os.environ.get("ISOHOME")], want_file=True)
    if isohome:
        defaults["ISOHOME"] = isohome
    snapshot = _first_existing(
        [os.environ.get("NAV_SNAPSHOT_ROOT_289")],
        want_file=False,
    )
    if snapshot:
        defaults["NAV_SNAPSHOT_ROOT_289"] = snapshot
    for key, revision, name in (
        ("NAV_PACK_289", "289", "274bot.navpack"),
        ("NAV_FLAGS_289", "289", "274bot.navflags"),
        ("NAV_PACK_274", "274", "274bot.navpack"),
    ):
        found = _local_data_nav(repo, revision, name)
        if found:
            defaults[key] = found
    for key in (
        "NAV_PACK_289",
        "NAV_FLAGS_289",
        "NAV_PACK_274",
    ):
        if key in os.environ and key not in defaults:
            defaults[key] = os.environ[key]
    for key, value in os.environ.items():
        if re.fullmatch(r"ENGINE_[A-Z0-9]+_(DIR|GAME_PORT|HTTP_PORT)", key):
            defaults[key] = value
    if not defaults.get("ENGINE_B_DIR") and defaults.get("ENGINE_A_DIR"):
        defaults["ENGINE_B_DIR"] = defaults["ENGINE_A_DIR"]
    return defaults

def require_isohome(cells: list[live_map.Cell]) -> None:
    if not any("${ISOHOME:?" in cell.command for cell in cells):
        return
    value = os.environ.get("ISOHOME")
    if not value:
        raise live_map.MapError(
            "ISOHOME is required by the selected live cells; set it in your local lab.env"
        )
    isohome = Path(value)
    if not isohome.is_absolute() or not isohome.is_file() or not os.access(isohome, os.X_OK):
        raise live_map.MapError(
            f"ISOHOME must name an absolute executable isohome wrapper: {isohome}"
        )


def require_configured_paths(cells: list[live_map.Cell]) -> None:
    required_directories = (
        "ENGINE_A_DIR",
        "ENGINE_Q_DIR",
        "ENGINE_B_DIR",
        "NAV_SNAPSHOT_ROOT_289",
    )
    for name in required_directories:
        if not any(
            f"${{{name}:?" in cell.command for cell in cells
        ):
            continue
        value = os.environ.get(name)
        if not value and name == "ENGINE_B_DIR":
            value = os.environ.get("ENGINE_A_DIR")
        if not value:
            raise live_map.MapError(
                f"{name} is required by the selected live cells; set it in your local lab.env"
            )
        if not Path(value).is_dir():
            raise live_map.MapError(
                f"{name} must name an existing directory: {value}"
            )


def cell_names(config: dict) -> dict[str, live_map.Cell]:
    found: dict[str, live_map.Cell] = {}
    for index, row in enumerate(config["cover"]):
        for spec in row["cells"]:
            cell = live_map._cell_fields(spec, f"cover row {index + 1}")
            if cell.name in found and found[cell.name] != cell:
                raise live_map.MapError(f"cell {cell.name!r} has conflicting commands")
            found[cell.name] = cell
    return found


def resolve_cells(config: dict, names: list[str]) -> list[live_map.Cell]:
    registry = cell_names(config)
    missing = [name for name in names if name not in registry]
    if missing:
        raise live_map.MapError(f"unknown cells: {', '.join(missing)}")
    return [registry[name] for name in names]


def bind_world_engine_dir(
    env: dict[str, str], cell_name: str, command: str, game_port: int, http_port: int
) -> None:
    if env.get("WORLD_ENGINE_DIR") or not re.search(r"\$\{?WORLD_ENGINE_DIR\b", command):
        return
    endpoints = dict(_ENGINE_ENDPOINTS)
    for key in env:
        if re.fullmatch(r"ENGINE_[A-Z0-9]+_DIR", key):
            endpoints.setdefault(key.removesuffix("_DIR"), (None, None))
    matches = [
        f"{name}_DIR" for name, (game, http) in endpoints.items()
        if env.get(f"{name}_GAME_PORT", str(game)) == str(game_port)
        and env.get(f"{name}_HTTP_PORT", str(http)) == str(http_port)
    ]
    configured = [name for name in matches if env.get(name)]
    if configured:
        matches = configured
    if len(matches) != 1:
        detail = (
            f"ambiguous engine directory mapping ({', '.join(matches)})"
            if matches else "no engine directory mapping"
        )
        raise live_map.MapError(
            f"{cell_name}: {detail} for endpoint {game_port}/{http_port}; "
            "configure ENGINE_<name>_GAME_PORT and ENGINE_<name>_HTTP_PORT "
            "with ENGINE_<name>_DIR, or set WORLD_ENGINE_DIR explicitly"
        )
    name = matches[0]
    value = env.get(name)
    if not value:
        raise live_map.MapError(
            f"{cell_name}: {name} is required for endpoint {game_port}/{http_port}; "
            "configure it in your local environment or set WORLD_ENGINE_DIR explicitly"
        )
    if not Path(value).is_dir():
        raise live_map.MapError(
            f"{cell_name}: {name} must name an existing directory: {value}"
        )
    env["WORLD_ENGINE_DIR"] = value


def build_cell_env(
    *,
    cell_name: str,
    cell_command: str,
    prefix: str,
    live_evidence_dir: str,
    bot_cache_dir: str,
    client_unpack_dir: str,
    bot_unpack_dir: str,
    panel_home: str,
    repo: str,
    engine_game_port: int,
    engine_http_port: int,
    quest_game_port: int,
    quest_http_port: int,
    defaults: dict[str, str] | None = None,
    catalog_root: str | None = None,
    partner_prefix: str | None = None,
) -> tuple[dict[str, str], str]:
    reject_tick_override(cell_name, cell_command)
    quest, game_port, http_port = cell_engine_ports(
        cell_command,
        engine_game_port,
        engine_http_port,
        quest_game_port,
        quest_http_port,
    )
    command = apply_ports(cell_command, game_port, http_port)
    env = dict(os.environ)
    env.pop("QUESTER_TICK_MS", None)
    env.pop("QUESTER_SPEED_RESTORE", None)
    resolved = dict(defaults) if defaults else {}
    # Engine B's client-cache fallback must not count as endpoint configuration.
    engine_b_default = resolved.pop("ENGINE_B_DIR", None)
    for key, value in resolved.items():
        if key not in env or not env[key]:
            env[key] = value
    bind_world_engine_dir(env, cell_name, command, game_port, http_port)
    if not env.get("ENGINE_B_DIR") and engine_b_default:
        env["ENGINE_B_DIR"] = engine_b_default
    if catalog_root is not None:
        env["CATALOG_ROOT"] = catalog_root
    env["BOT_LIVE_NAME_PREFIX"] = prefix
    if partner_prefix is not None:
        env["BOT_LIVE_PARTNER_NAME_PREFIX"] = partner_prefix
    env["BOT_NAV_BUILD"] = "skip"
    env["WORLD_GAME_PORT"] = str(game_port)
    env["WORLD_HTTP_PORT"] = str(http_port)
    env["LIVE_EVIDENCE_DIR"] = live_evidence_dir
    env["BOT_CACHE_DIR"] = bot_cache_dir
    env["CLIENT_UNPACK_DIR"] = client_unpack_dir
    env["BOT_UNPACK_DIR"] = bot_unpack_dir
    env["PANEL_LIVE_HOME"] = panel_home
    env["ISOHOME_DIR"] = str(Path(live_evidence_dir) / "home")
    env["PWD"] = str(Path(repo).resolve())
    if quest:
        env["QUESTER_SPEED_RESTORE"] = "0"
    env["CARGO_TERM_COLOR"] = "never"
    return env, command


def repo_head(repo: Path) -> str:
    result = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise live_map.MapError(f"git rev-parse HEAD failed: {result.stderr.strip()}")
    return result.stdout.strip()


def ensure_clean(repo: Path) -> None:
    result = subprocess.run(
        ["git", "-C", str(repo), "status", "--porcelain", "--untracked-files=no"],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise live_map.MapError(f"git status failed: {result.stderr.strip()}")
    if result.stdout.strip():
        raise live_map.MapError(
            f"refusing to run: {repo} has uncommitted tracked changes:\n{result.stdout.strip()}"
        )


def load_map_for_repo(repo: Path) -> dict:
    candidate = repo / "tools" / "live-map" / "map.toml"
    if candidate.is_file():
        return live_map.load_map(candidate)
    return live_map.load_map()

def load_upstream_manifest_for_repo(repo: Path) -> live_map.UpstreamManifest:
    return live_map.load_upstream_manifest(
        repo / "tools" / "live-map" / "upstream-cases.json"
    )


def upstream_cases_from_env(
    manifest: live_map.UpstreamManifest, raw_case_ids: str | None = None
) -> tuple[live_map.UpstreamCase, ...]:
    value = os.environ.get("UEP_CASES", "") if raw_case_ids is None else raw_case_ids
    case_ids = [part.strip() for part in value.split(",")]
    if not value.strip() or any(not case_id for case_id in case_ids):
        raise live_map.MapError(
            "run-cells: set UEP_CASES to one or more comma-separated adopted case ids"
        )
    return live_map.resolve_upstream_cases(manifest, case_ids)


def ensure_upstream_archive(
    archive_value: str | None, cases: tuple[live_map.UpstreamCase, ...]
) -> Path:
    if not archive_value:
        raise live_map.MapError(
            "run-cells: set UEP_UPSTREAM to the frozen upstream source archive"
        )
    archive = Path(archive_value)
    if not archive.is_absolute() or not archive.is_dir():
        raise live_map.MapError(
            f"run-cells: UEP_UPSTREAM must name an existing absolute directory: {archive}"
        )
    missing = [case.path for case in cases if not (archive / case.path).is_file()]
    if missing:
        raise live_map.MapError(
            f"run-cells: UEP_UPSTREAM is missing selected case files: {', '.join(missing)}"
        )
    for case in cases:
        if case.sha256 is None:
            continue
        try:
            actual_sha256 = hashlib.sha256(
                (archive / case.path).read_bytes()
            ).hexdigest()
        except OSError as error:
            raise live_map.MapError(
                f"run-cells: cannot read UEP_UPSTREAM case {case.id}: {error}"
            ) from error
        if actual_sha256 != case.sha256.lower():
            raise live_map.MapError(
                f"run-cells: UEP_UPSTREAM source hash does not match case {case.id}"
            )
    return archive.resolve()


def read_upstream_verdict(
    sink_path: Path,
    *,
    manifest: live_map.UpstreamManifest,
    cases: tuple[live_map.UpstreamCase, ...],
    upstream_archive: Path,
    host_commit: str,
) -> tuple[UpstreamCaseResult, ...]:
    prefix = f"invalid upstream verdict sink {sink_path}: "
    try:
        raw = json.loads(sink_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise live_map.MapError(f"{prefix}{error}") from error
    if not isinstance(raw, dict) or set(raw) != {
        "pin",
        "abi_pin",
        "host_commit",
        "results",
    }:
        raise live_map.MapError(f"{prefix}expected pin, abi_pin, host_commit, and results")
    if raw["pin"] != manifest.pin or raw["abi_pin"] != manifest.abi_pin:
        raise live_map.MapError(f"{prefix}source or ABI pin does not match metadata")
    if raw["host_commit"] != host_commit:
        raise live_map.MapError(f"{prefix}host_commit does not match the selected repository")
    if not isinstance(raw["results"], list):
        raise live_map.MapError(f"{prefix}results must be an array")

    expected = {case.id: case for case in cases}
    actual: dict[str, UpstreamCaseResult] = {}
    classifications = {
        "compat defect",
        "adapter defect",
        "upstream assumption",
        "environment",
    }
    for result in raw["results"]:
        if not isinstance(result, dict):
            raise live_map.MapError(f"{prefix}each result must be an object")
        case_id = result.get("id")
        if not isinstance(case_id, str) or case_id not in expected:
            raise live_map.MapError(f"{prefix}result has an unexpected case id")
        if case_id in actual:
            raise live_map.MapError(f"{prefix}duplicate result for {case_id}")
        case = expected[case_id]
        metadata = {
            "id": case.id,
            "path": case.path,
            "family": case.family,
            "capabilities": list(case.capabilities),
            "deadline_seconds": case.deadline_seconds,
            "gate_class": case.gate_class,
            "eligibility": case.eligibility,
            "family_paths": list(case.family_paths),
        }
        required_fields = set(metadata) | {
            "eligibility_reason",
            "reason",
            "verdict",
            "seconds",
            "sha256",
        }
        if set(result) not in (required_fields, required_fields | {"classification"}):
            raise live_map.MapError(f"{prefix}case {case_id} has unexpected result fields")
        if any(result.get(key) != value for key, value in metadata.items()):
            raise live_map.MapError(f"{prefix}metadata does not match case {case_id}")
        if result.get("eligibility_reason") != case.reason:
            raise live_map.MapError(
                f"{prefix}eligibility_reason does not match case {case_id}"
            )
        verdict = result.get("verdict")
        if verdict not in ("PASS", "FAIL", "UNSUPPORTED"):
            raise live_map.MapError(f"{prefix}case {case_id} has an invalid verdict")
        reason = result.get("reason")
        if not isinstance(reason, str) or (verdict != "PASS" and not reason.strip()):
            raise live_map.MapError(f"{prefix}case {case_id} has an invalid result reason")
        seconds = result.get("seconds")
        if isinstance(seconds, bool) or not isinstance(seconds, (int, float)):
            raise live_map.MapError(f"{prefix}case {case_id} has invalid seconds")
        try:
            seconds_value = float(seconds)
        except (OverflowError, ValueError):
            raise live_map.MapError(f"{prefix}case {case_id} has invalid seconds")
        if not math.isfinite(seconds_value) or seconds_value < 0:
            raise live_map.MapError(f"{prefix}case {case_id} has invalid seconds")
        sha256 = result.get("sha256")
        if not isinstance(sha256, str) or re.fullmatch(r"[0-9a-fA-F]{64}", sha256) is None:
            raise live_map.MapError(f"{prefix}case {case_id} has an invalid source SHA-256")
        try:
            source_sha256 = hashlib.sha256(
                (upstream_archive / case.path).read_bytes()
            ).hexdigest()
        except OSError as error:
            raise live_map.MapError(
                f"{prefix}cannot read selected source file for {case_id}: {error}"
            ) from error
        if sha256.lower() != source_sha256 or (
            case.sha256 is not None and sha256.lower() != case.sha256.lower()
        ):
            raise live_map.MapError(f"{prefix}source hash does not match case {case_id}")
        classification = result.get("classification")
        if verdict == "FAIL":
            if not isinstance(classification, str) or classification not in classifications:
                raise live_map.MapError(
                    f"{prefix}failed case {case_id} needs a supported classification"
                )
        elif "classification" in result:
            raise live_map.MapError(
                f"{prefix}case {case_id} classification is only valid for FAIL"
            )
        actual[case_id] = UpstreamCaseResult(
            id=case_id,
            verdict=verdict,
            gate_class=case.gate_class,
            reason=reason,
            seconds=seconds_value,
            classification=classification,
        )
    missing_ids = [case.id for case in cases if case.id not in actual]
    if missing_ids:
        raise live_map.MapError(
            f"{prefix}missing results for selected cases: {', '.join(missing_ids)}"
        )
    return tuple(actual[case.id] for case in cases)


def _utc_now() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def run_one_cell(
    *,
    cell: live_map.Cell,
    repo: Path,
    env: dict[str, str],
    command: str,
    log_path: Path,
) -> tuple[int, str, str, int]:
    import time

    log_path.parent.mkdir(parents=True, exist_ok=True)
    start = _utc_now()
    begin = time.monotonic()
    with log_path.open("w", encoding="utf-8") as stream:
        result = subprocess.run(
            ["bash", "-lc", command],
            cwd=str(repo),
            env=env,
            stdout=stream,
            stderr=subprocess.STDOUT,
            check=False,
            text=True,
        )
    duration = int(time.monotonic() - begin)
    return result.returncode, start, _utc_now(), duration


def write_receipt(path: Path, fields: dict[str, str]) -> None:
    order = (
        "cell",
        "pass",
        "repo",
        "head",
        "prefix",
        "command",
        "start_utc",
        "end_utc",
        "duration_seconds",
        "exit_code",
        "log",
        "evidence_dir",
        "catalog_root",
        "isohome_dir",
        "unpack_source",
    )
    lines = [f"{key}={fields[key]}" for key in order if key in fields]
    for key in sorted(set(fields) - set(order)):
        lines.append(f"{key}={fields[key]}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def format_summary(
    results: list[RunResult],
    *,
    repo: str,
    head: str,
    prefix: str,
    evidence: str,
) -> str:
    lines = [
        "Live-cell run summary",
        f"repo={repo} head={head} prefix={prefix} evidence={evidence}",
        "",
        "| cell | pass | exit | seconds | start_utc | end_utc | log |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for item in results:
        lines.append(
            f"| {item.cell} | {item.passed_pass} | {item.exit_code} | "
            f"{item.duration_seconds} | {item.start_utc} | {item.end_utc} | "
            f"{item.log_path} |"
        )
    for item in results:
        lines.append("")
        lines.append(f"{item.cell} pass {item.passed_pass} command={item.command}")
        lines.append(f"{item.cell} pass {item.passed_pass} start_utc={item.start_utc}")
        lines.append(f"{item.cell} pass {item.passed_pass} end_utc={item.end_utc}")
        for case in item.upstream_results:
            reason = case.reason.replace("\n", " ").replace("\r", " ")
            classification = case.classification or ""
            lines.append(
                f"  upstream {case.id} verdict={case.verdict} "
                f"class={case.gate_class} seconds={case.seconds:g} "
                f"classification={classification} reason={reason}"
            )
    passed = sum(1 for item in results if item.exit_code == 0)
    lines.append("")
    lines.append(f"passed {passed}/{len(results)}")
    return "\n".join(lines)


def run_all(
    cells: list[live_map.Cell],
    *,
    repo: Path,
    evidence_root: Path,
    prefix: str,
    passes: int,
    engine_game_port: int,
    engine_http_port: int,
    quest_game_port: int,
    quest_http_port: int,
    defaults: dict[str, str] | None = None,
    catalog_root: str | None = None,
    unpack_source: str | None = None,
    partner_prefix: str | None = None,
    upstream_manifest: live_map.UpstreamManifest | None = None,
    upstream_cases: tuple[live_map.UpstreamCase, ...] = (),
    upstream_archive: Path | None = None,
    runner: Callable[..., tuple[int, str, str, int]] | None = None,
    jobs: int = 1,
) -> list[RunResult]:
    if jobs < 1:
        raise live_map.MapError("run-cells: jobs must be at least 1")
    if jobs > 1 and len({cell.name for cell in cells}) != len(cells):
        raise live_map.MapError("run-cells: parallel runs cannot contain duplicate cell names")
    has_upstream_runner = any(
        cell.name == live_map.UPSTREAM_RUNNER_CELL for cell in cells
    )
    upstream_ready = (
        upstream_manifest is not None
        and bool(upstream_cases)
        and upstream_archive is not None
    )
    if has_upstream_runner and runner is None and not upstream_ready:
        raise live_map.MapError(
            "run-cells: the upstream runner needs metadata, UEP_CASES, and UEP_UPSTREAM"
        )
    head = repo_head(repo)
    run_fn = runner or run_one_cell_by_args
    prefixes = _cell_prefixes(cells, prefix, partner_prefix, jobs)
    precompile_failures: dict[int, str] = {}

    if jobs > 1 and runner is None:
        precompile_jobs: dict[
            tuple[str, ...], tuple[live_map.Cell, dict[str, str], str]
        ] = {}
        cell_build_keys: dict[int, tuple[str, ...]] = {}
        for index, cell in enumerate(cells):
            cell_dir = evidence_root / cell.name
            pass_dir = cell_dir / "pass1"
            live_dir = pass_dir / "evidence"
            pass_cache_dir = live_dir / "cache-289"
            client_dir = cell_dir / "client-unpack"
            panel_home = pass_dir / "panel-home"
            env, command = build_cell_env(
                cell_name=cell.name,
                cell_command=cell.command,
                prefix=prefixes[index][0],
                live_evidence_dir=str(live_dir),
                bot_cache_dir=str(pass_cache_dir),
                client_unpack_dir=str(client_dir),
                bot_unpack_dir=str(client_dir),
                panel_home=str(panel_home),
                repo=str(repo),
                engine_game_port=engine_game_port,
                engine_http_port=engine_http_port,
                quest_game_port=quest_game_port,
                quest_http_port=quest_http_port,
                defaults=defaults,
                catalog_root=catalog_root,
                partner_prefix=prefixes[index][1],
            )
            precompile = _cargo_test_precompile(command)
            if precompile is None:
                continue
            key, precompile_command = precompile
            if cell.name == live_map.UPSTREAM_RUNNER_CELL:
                env.update(
                    {
                        "UEP_CASES": ",".join(case.id for case in upstream_cases),
                        "UEP_UPSTREAM": str(upstream_archive),
                        "UEP_OUTPUT": str(live_dir / "upstream-precompile"),
                        "UEP_HOST_COMMIT": head,
                    }
                )
            precompile_jobs.setdefault(key, (cell, env, precompile_command))
            cell_build_keys[index] = key

        for index, (key, (cell, env, command)) in enumerate(precompile_jobs.items(), 1):
            digest = hashlib.sha256(repr(key).encode("utf-8")).hexdigest()[:12]
            log_path = evidence_root / "precompile" / f"{digest}.log"
            log_path.parent.mkdir(parents=True, exist_ok=True)
            try:
                with log_path.open("w", encoding="utf-8") as stream:
                    result = subprocess.run(
                        ["bash", "-lc", command],
                        cwd=str(repo),
                        env=env,
                        stdout=stream,
                        stderr=subprocess.STDOUT,
                        check=False,
                        text=True,
                    )
                if result.returncode != 0:
                    message = _precompile_failure_message(
                        log_path, f"exit code {result.returncode}"
                    )
                    for cell_index, cell_key in cell_build_keys.items():
                        if cell_key == key:
                            precompile_failures[cell_index] = message
            except Exception as error:
                message = _precompile_failure_message(log_path, str(error))
                for cell_index, cell_key in cell_build_keys.items():
                    if cell_key == key:
                        precompile_failures[cell_index] = message

    def run_cell(index: int) -> list[RunResult]:
        cell = cells[index]
        cell_prefix, cell_partner_prefix = prefixes[index]
        cell_dir = evidence_root / cell.name
        cache_dir = cell_dir / "cache-289"
        client_dir = cell_dir / "client-unpack"
        cache_dir.mkdir(parents=True, exist_ok=True)
        client_dir.mkdir(parents=True, exist_ok=True)
        cell_passes = 1 if cell.name == live_map.UPSTREAM_RUNNER_CELL else passes
        cell_results: list[RunResult] = []
        for passed_pass in range(1, cell_passes + 1):
            pass_dir = cell_dir / f"pass{passed_pass}"
            live_dir = pass_dir / "evidence"
            panel_home = pass_dir / "panel-home"
            pass_cache_dir = live_dir / "cache-289"
            log_path = pass_dir / "cell.log"
            receipt_path = pass_dir / "receipt.txt"
            upstream_output: Path | None = None
            unpack_record: str | None = None
            upstream_results: tuple[UpstreamCaseResult, ...] = ()
            env: dict[str, str] = {}
            command = cell.command
            start = _utc_now()
            try:
                live_dir.mkdir(parents=True, exist_ok=True)
                panel_home.mkdir(parents=True, exist_ok=True)
                (live_dir / "tui").mkdir(parents=True, exist_ok=True)
                (live_dir / "home").mkdir(parents=True, exist_ok=True)
                shutil.copytree(cache_dir, pass_cache_dir, symlinks=False)
                if unpack_source is not None and "PANEL_LIVE_HOME" in cell.command:
                    unpack_record = stage_panel_unpack(panel_home, unpack_source)
                env, command = build_cell_env(
                    cell_name=cell.name,
                    cell_command=cell.command,
                    prefix=cell_prefix,
                    live_evidence_dir=str(live_dir),
                    bot_cache_dir=str(pass_cache_dir),
                    client_unpack_dir=str(client_dir),
                    bot_unpack_dir=str(client_dir),
                    panel_home=str(panel_home),
                    repo=str(repo),
                    engine_game_port=engine_game_port,
                    engine_http_port=engine_http_port,
                    quest_game_port=quest_game_port,
                    quest_http_port=quest_http_port,
                    defaults=defaults,
                    catalog_root=catalog_root,
                    partner_prefix=cell_partner_prefix,
                )
                if cell.name == live_map.UPSTREAM_RUNNER_CELL and upstream_ready:
                    if upstream_manifest is None or upstream_archive is None:
                        raise live_map.MapError(
                            "run-cells: upstream runner inputs were not resolved"
                        )
                    upstream_output = Path(
                        tempfile.mkdtemp(prefix="upstream-", dir=live_dir)
                    )
                    env.update(
                        {
                            "UEP_CASES": ",".join(case.id for case in upstream_cases),
                            "UEP_UPSTREAM": str(upstream_archive),
                            "UEP_OUTPUT": str(upstream_output.resolve()),
                            "UEP_HOST_COMMIT": head,
                        }
                    )
                if index in precompile_failures:
                    raise RuntimeError(precompile_failures[index])
                exit_code, start, end, duration = run_fn(
                    cell=cell,
                    repo=repo,
                    env=env,
                    command=command,
                    log_path=log_path,
                )
            except Exception as error:  # Keep failures local to this pass.
                exit_code, end, duration = 1, _utc_now(), 0
                log_path.parent.mkdir(parents=True, exist_ok=True)
                with log_path.open("a", encoding="utf-8") as stream:
                    stream.write(f"\nrunner error: {error}\n")
            if cell.name == live_map.UPSTREAM_RUNNER_CELL and upstream_ready:
                try:
                    if (
                        upstream_output is None
                        or upstream_manifest is None
                        or upstream_archive is None
                    ):
                        raise live_map.MapError(
                            "run-cells: upstream verdict sink inputs were not configured"
                        )
                    upstream_results = read_upstream_verdict(
                        upstream_output / "verdict.json",
                        manifest=upstream_manifest,
                        cases=upstream_cases,
                        upstream_archive=upstream_archive,
                        host_commit=head,
                    )
                    if exit_code == 0 and any(
                        case.gate_class == "gating" and case.verdict != "PASS"
                        for case in upstream_results
                    ):
                        exit_code = 1
                except live_map.MapError as error:
                    exit_code = 1
                    with log_path.open("a", encoding="utf-8") as stream:
                        stream.write(f"\nverdict sink error: {error}\n")
            receipt_fields: dict[str, str] = {
                "cell": cell.name,
                "pass": str(passed_pass),
                "repo": str(repo),
                "head": head,
                "prefix": cell_prefix,
                "command": command,
                "start_utc": start,
                "end_utc": end,
                "duration_seconds": str(duration),
                "exit_code": str(exit_code),
                "log": str(log_path),
                "evidence_dir": str(live_dir),
                "isohome_dir": env.get("ISOHOME_DIR", ""),
            }
            if "BOT_LIVE_PARTNER_NAME_PREFIX" in cell.command:
                actual_partner_prefix = env.get("BOT_LIVE_PARTNER_NAME_PREFIX")
                if actual_partner_prefix is not None:
                    receipt_fields["partner_prefix"] = actual_partner_prefix
            if catalog_root is not None:
                receipt_fields["catalog_root"] = catalog_root
            if unpack_record is not None:
                receipt_fields["unpack_source"] = unpack_record
            if upstream_output is not None:
                receipt_fields["verdict_sink"] = str(upstream_output / "verdict.json")
            write_receipt(receipt_path, receipt_fields)
            cell_results.append(
                RunResult(
                    cell=cell.name,
                    passed_pass=passed_pass,
                    exit_code=exit_code,
                    duration_seconds=duration,
                    log_path=log_path,
                    receipt_path=receipt_path,
                    command=command,
                    start_utc=start,
                    end_utc=end,
                    upstream_results=upstream_results,
                )
            )
        return cell_results

    results_by_index: list[list[RunResult] | None] = [None] * len(cells)
    if jobs == 1:
        for index in range(len(cells)):
            results_by_index[index] = run_cell(index)
    else:
        gate = _CellExecutionGate()
        order = sorted(range(len(cells)), key=lambda index: (_cell_priority(cells[index]), index))
        executor = concurrent.futures.ThreadPoolExecutor(max_workers=jobs)
        futures: dict[concurrent.futures.Future[list[RunResult]], int] = {}
        try:
            for index in order:
                future = executor.submit(
                    gate.run,
                    lambda index=index: run_cell(index),
                    exclusive=is_exclusive_cell(cells[index]),
                )
                futures[future] = index
            for future in concurrent.futures.as_completed(futures):
                index = futures[future]
                try:
                    results_by_index[index] = future.result()
                except Exception as error:
                    # A failed worker must not prevent the other futures from completing.
                    cell = cells[index]
                    cell_passes = (
                        1 if cell.name == live_map.UPSTREAM_RUNNER_CELL else passes
                    )
                    failed_results = []
                    for passed_pass in range(1, cell_passes + 1):
                        pass_dir = evidence_root / cell.name / f"pass{passed_pass}"
                        log_path = pass_dir / "cell.log"
                        receipt_path = pass_dir / "receipt.txt"
                        start = _utc_now()
                        end = _utc_now()
                        try:
                            log_path.parent.mkdir(parents=True, exist_ok=True)
                            log_path.write_text(
                                f"worker error: {error}\n", encoding="utf-8"
                            )
                            write_receipt(
                                receipt_path,
                                {
                                    "cell": cell.name,
                                    "pass": str(passed_pass),
                                    "repo": str(repo),
                                    "head": head,
                                    "prefix": prefixes[index][0],
                                    "command": cell.command,
                                    "start_utc": start,
                                    "end_utc": end,
                                    "duration_seconds": "0",
                                    "exit_code": "1",
                                    "log": str(log_path),
                                    "evidence_dir": str(pass_dir / "evidence"),
                                },
                            )
                        except Exception as artifact_error:
                            print(
                                "run-cells: cannot write worker failure artifacts "
                                f"for {cell.name}: {artifact_error}",
                                file=sys.stderr,
                            )
                        failed_results.append(
                            RunResult(
                                cell=cell.name,
                                passed_pass=passed_pass,
                                exit_code=1,
                                duration_seconds=0,
                                log_path=log_path,
                                receipt_path=receipt_path,
                                command=cell.command,
                                start_utc=start,
                                end_utc=end,
                            )
                        )
                    results_by_index[index] = failed_results
        except BaseException:
            gate.cancel()
            executor.shutdown(wait=True, cancel_futures=True)
            raise
        else:
            executor.shutdown(wait=True)
    return [
        result
        for cell_results in results_by_index
        if cell_results is not None
        for result in cell_results
    ]


def run_one_cell_by_args(**kwargs) -> tuple[int, str, str, int]:  # pragma: no cover
    return run_one_cell(**kwargs)


def main(argv: list[str] | None = None) -> int:
    args = parse_run_args(argv)
    repo = Path(args.repo)
    if not repo.is_dir():
        print(f"run-cells: --repo is not a directory: {repo}", file=sys.stderr)
        return 2
    evidence_root = Path(args.evidence)
    try:
        if not args.dry_run:
            ensure_clean(repo)
        config = load_map_for_repo(repo)
        upstream_manifest: live_map.UpstreamManifest | None = None
        upstream_cases: tuple[live_map.UpstreamCase, ...] = ()
        upstream_archive: Path | None = None
        if args.cells:
            names = [part.strip() for part in args.cells.split(",") if part.strip()]
            if not names:
                print("run-cells: --cells is empty", file=sys.stderr)
                return 2
            cells = resolve_cells(config, names)
            if any(cell.name == live_map.UPSTREAM_RUNNER_CELL for cell in cells):
                upstream_manifest = load_upstream_manifest_for_repo(repo)
                upstream_cases = upstream_cases_from_env(upstream_manifest)
                upstream_archive = ensure_upstream_archive(
                    os.environ.get("UEP_UPSTREAM"), upstream_cases
                )
        else:
            paths = live_map.diff_paths(args.diff, repo)
            upstream_manifest = load_upstream_manifest_for_repo(repo)
            plan = live_map.make_plan(paths, config, upstream_manifest)
            cells = list(plan.cells)
            upstream_cases = plan.upstream_cases
            if upstream_cases:
                upstream_archive = ensure_upstream_archive(
                    os.environ.get("UEP_UPSTREAM"), upstream_cases
                )
            if plan.uncovered or plan.unclassified:
                print(
                    "run-cells: diff has uncovered or unclassified paths; "
                    "running covering cells only",
                    file=sys.stderr,
                )
            if not cells:
                print("run-cells: diff selects no cells", file=sys.stderr)
                return 1
        ensure_no_tick_override(cells)
        catalog_root = ensure_catalog_root(cells, args.catalog_root)
        unpack_source = ensure_unpack_source(cells, args.unpack_source)
        partner_prefix = ensure_partner_prefix(cells, args.partner_prefix, args.prefix)
        require_isohome(cells)
        require_configured_paths(cells)

        defaults = host_defaults(repo)
        if args.dry_run:
            for cell in cells:
                cell_dir = evidence_root / cell.name
                pass_dir = cell_dir / "pass1"
                live_dir = pass_dir / "evidence"
                env, command = build_cell_env(
                    cell_name=cell.name,
                    cell_command=cell.command,
                    prefix=args.prefix,
                    live_evidence_dir=str(live_dir),
                    bot_cache_dir=str(live_dir / "cache-289"),
                    client_unpack_dir=str(cell_dir / "client-unpack"),
                    bot_unpack_dir=str(cell_dir / "client-unpack"),
                    panel_home=str(pass_dir / "panel-home"),
                    repo=str(repo),
                    engine_game_port=args.engine_game_port,
                    engine_http_port=args.engine_http_port,
                    quest_game_port=args.quest_game_port,
                    quest_http_port=args.quest_http_port,
                    defaults=defaults,
                    catalog_root=catalog_root,
                    partner_prefix=partner_prefix,
                )
                print(json.dumps({
                    "cell": cell.name, "command": command,
                    "env": {
                        name: env[name] for name in (
                            "WORLD_ENGINE_DIR", "WORLD_GAME_PORT", "WORLD_HTTP_PORT"
                        ) if name in env
                    },
                }))
            return 0
        evidence_root.mkdir(parents=True, exist_ok=True)
        results = run_all(
            cells,
            repo=repo,
            evidence_root=evidence_root,
            prefix=args.prefix,
            passes=args.passes,
            jobs=args.jobs,
            engine_game_port=args.engine_game_port,
            engine_http_port=args.engine_http_port,
            quest_game_port=args.quest_game_port,
            quest_http_port=args.quest_http_port,
            defaults=defaults,
            catalog_root=catalog_root,
            unpack_source=unpack_source,
            partner_prefix=partner_prefix,
            upstream_manifest=upstream_manifest,
            upstream_cases=upstream_cases,
            upstream_archive=upstream_archive,
        )
        head = repo_head(repo)
        summary = format_summary(
            results,
            repo=str(repo),
            head=head,
            prefix=args.prefix,
            evidence=str(evidence_root),
        )
        print(summary)
        (evidence_root / "summary.txt").write_text(summary + "\n", encoding="utf-8")
        return 0 if all(item.exit_code == 0 for item in results) else 1
    except live_map.MapError as error:
        print(f"run-cells: {error}", file=sys.stderr)
        return 2





if __name__ == "__main__":
    raise SystemExit(main())
