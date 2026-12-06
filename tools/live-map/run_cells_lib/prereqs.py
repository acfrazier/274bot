"""Pre-flight checks that bind selected cells to lab configuration."""
from __future__ import annotations

import argparse
import os
import re
from pathlib import Path

import live_map
from run_cells_lib.constants import (
    DEFAULT_QUEST_GAME_PORT,
    DEFAULT_QUEST_HTTP_PORT,
)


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