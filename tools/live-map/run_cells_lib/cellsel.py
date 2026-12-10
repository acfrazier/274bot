"""Cell registry lookup and per-cell environment construction."""
from __future__ import annotations

import os
import re
from pathlib import Path

import live_map
from run_cells_lib.constants import _ENGINE_ENDPOINTS
from run_cells_lib.models import CellEnvRequest
from run_cells_lib.paths_env import apply_ports
from run_cells_lib.prereqs import cell_engine_ports, reject_tick_override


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


def resolve_suite(config: dict, prefixes: list[str]) -> list[live_map.Cell]:
    registry = cell_names(config)
    selected: dict[str, live_map.Cell] = {}
    missing: list[str] = []
    for prefix in prefixes:
        matches = [
            cell for name, cell in registry.items() if name.startswith(prefix)
        ]
        if not matches:
            missing.append(prefix)
            continue
        for cell in matches:
            selected[cell.name] = cell
    if missing:
        raise live_map.MapError(
            f"no cells match suite prefix: {', '.join(missing)}"
        )
    return [selected[name] for name in sorted(selected)]


def _endpoint_matches(
    env: dict[str, str], endpoints: dict, game_port: int, http_port: int
) -> list[str]:
    return [
        f"{name}_DIR" for name, (game, http) in endpoints.items()
        if env.get(f"{name}_GAME_PORT", str(game)) == str(game_port)
        and env.get(f"{name}_HTTP_PORT", str(http)) == str(http_port)
    ]


def _configured_endpoint(env: dict[str, str], game_port: int, http_port: int) -> dict:
    endpoints = dict(_ENGINE_ENDPOINTS)
    for key in env:
        if re.fullmatch(r"ENGINE_[A-Z0-9]+_DIR", key):
            endpoints.setdefault(key.removesuffix("_DIR"), (None, None))
    matches = _endpoint_matches(env, endpoints, game_port, http_port)
    configured = [name for name in matches if env.get(name)]
    if configured:
        matches = configured
    return matches


def _unique_endpoint_match(cell_name: str, matches: list[str], game_port: int, http_port: int) -> str:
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
    return matches[0]


def bind_world_engine_dir(
    env: dict[str, str], cell_name: str, command: str, game_port: int, http_port: int
) -> None:
    if env.get("WORLD_ENGINE_DIR") or not re.search(r"\$\{?WORLD_ENGINE_DIR\b", command):
        return
    matches = _configured_endpoint(env, game_port, http_port)
    name = _unique_endpoint_match(cell_name, matches, game_port, http_port)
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


def _apply_defaults(env: dict[str, str], defaults: dict[str, str] | None) -> str | None:
    resolved = dict(defaults) if defaults else {}
    # Engine B's client-cache fallback must not count as endpoint configuration.
    engine_b_default = resolved.pop("ENGINE_B_DIR", None)
    for key, value in resolved.items():
        if key not in env or not env[key]:
            env[key] = value
    return engine_b_default


def _set_run_environment(env: dict[str, str], request: CellEnvRequest, quest: bool, game_port: int, http_port: int) -> None:
    if request.catalog_root is not None:
        env["CATALOG_ROOT"] = request.catalog_root
    env["BOT_LIVE_NAME_PREFIX"] = request.prefix
    if request.partner_prefix is not None:
        env["BOT_LIVE_PARTNER_NAME_PREFIX"] = request.partner_prefix
    env["BOT_NAV_BUILD"] = "skip"
    env["WORLD_GAME_PORT"] = str(game_port)
    env["WORLD_HTTP_PORT"] = str(http_port)
    env["LIVE_EVIDENCE_DIR"] = request.live_evidence_dir
    env["BOT_CACHE_DIR"] = request.bot_cache_dir
    env["CLIENT_UNPACK_DIR"] = request.client_unpack_dir
    env["BOT_UNPACK_DIR"] = request.bot_unpack_dir
    env["PANEL_LIVE_HOME"] = request.panel_home
    env["ISOHOME_DIR"] = str(Path(request.live_evidence_dir) / "home")
    env["PWD"] = str(Path(request.repo).resolve())
    if quest:
        env["QUESTER_SPEED_RESTORE"] = "0"
    env["CARGO_TERM_COLOR"] = "never"


def build_cell_env(request: CellEnvRequest) -> tuple[dict[str, str], str]:
    reject_tick_override(request.cell_name, request.cell_command)
    quest, game_port, http_port = cell_engine_ports(
        request.cell_command,
        request.engine_game_port,
        request.engine_http_port,
        request.quest_game_port,
        request.quest_http_port,
    )
    command = apply_ports(request.cell_command, game_port, http_port)
    env = dict(os.environ)
    env.pop("QUESTER_TICK_MS", None)
    env.pop("QUESTER_SPEED_RESTORE", None)
    engine_b_default = _apply_defaults(env, request.defaults)
    bind_world_engine_dir(env, request.cell_name, command, game_port, http_port)
    if not env.get("ENGINE_B_DIR") and engine_b_default:
        env["ENGINE_B_DIR"] = engine_b_default
    _set_run_environment(env, request, quest, game_port, http_port)
    return env, command