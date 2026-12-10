"""Live name prefix allocation for cells."""
from __future__ import annotations

import hashlib
import os
import secrets
import shlex

import live_map
from run_cells_lib.constants import (
    _EXCLUSIVE_CELLS,
    _PINNED_PREFIX_CELLS,
    _PREFIX_ALPHABET,
    _PREFIX_LENGTH,
    _PREFIX_SPACE,
)
from run_cells_lib.prereqs import is_quest_cell



def default_prefix() -> str:
    reserved = {value.casefold() for value in _PINNED_PREFIX_CELLS.values()}
    while True:
        candidate = "".join(
            secrets.choice(_PREFIX_ALPHABET) for _ in range(_PREFIX_LENGTH)
        )
        if candidate.casefold() not in reserved:
            return candidate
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


def _single_cell_prefix(
    cell: live_map.Cell, prefix: str, partner_seed: str | None
) -> tuple[str, str | None]:
    primary = _literal_env_assignment(cell.command, "BOT_LIVE_NAME_PREFIX")
    if primary is None:
        primary = _PINNED_PREFIX_CELLS.get(cell.name, prefix)
    partner = _literal_env_assignment(
        cell.command, "BOT_LIVE_PARTNER_NAME_PREFIX"
    ) or partner_seed
    return (primary, partner)


def _fixed_assignments(
    cells: list[live_map.Cell],
) -> list[tuple[str | None, str | None]]:
    fixed: list[tuple[str | None, str | None]] = []
    for cell in cells:
        primary = _literal_env_assignment(cell.command, "BOT_LIVE_NAME_PREFIX")
        if primary is None:
            primary = _PINNED_PREFIX_CELLS.get(cell.name)
        partner = _literal_env_assignment(
            cell.command, "BOT_LIVE_PARTNER_NAME_PREFIX"
        )
        fixed.append((primary, partner))
    return fixed


def _multi_cell_prefixes(
    cells: list[live_map.Cell], prefix: str, partner_seed: str | None
) -> list[tuple[str, str | None]]:
    used = {prefix}
    used.update(_PINNED_PREFIX_CELLS.values())
    if partner_seed:
        used.add(partner_seed)
    fixed = _fixed_assignments(cells)
    for cell, (primary, partner) in zip(cells, fixed):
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
        return [_single_cell_prefix(cells[0], prefix, partner_seed)]
    return _multi_cell_prefixes(cells, prefix, partner_seed)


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