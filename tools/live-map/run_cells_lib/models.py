"""Result and request records used by the live-cell runner."""
from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Callable

import live_map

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


@dataclass
class CellEnvRequest:
    """Everything build_cell_env needs to build one cell's environment."""

    cell_name: str
    cell_command: str
    prefix: str
    live_evidence_dir: str
    bot_cache_dir: str
    client_unpack_dir: str
    bot_unpack_dir: str
    panel_home: str
    repo: str
    engine_game_port: int
    engine_http_port: int
    quest_game_port: int
    quest_http_port: int
    defaults: dict[str, str] | None = None
    catalog_root: str | None = None
    partner_prefix: str | None = None


@dataclass
class RunOptions:
    """Keyword bundle for run_all."""

    repo: Path
    evidence_root: Path
    prefix: str
    passes: int
    engine_game_port: int
    engine_http_port: int
    quest_game_port: int
    quest_http_port: int
    defaults: dict[str, str] | None = None
    catalog_root: str | None = None
    unpack_source: str | None = None
    partner_prefix: str | None = None
    upstream_manifest: live_map.UpstreamManifest | None = None
    upstream_cases: tuple[live_map.UpstreamCase, ...] = ()
    upstream_archive: Path | None = None
    runner: Callable[..., tuple[int, str, str, int]] | None = None
    jobs: int = 1