"""Shared data types of the live map: cells, upstream cases, and plans."""
from __future__ import annotations

from dataclasses import dataclass


class MapError(ValueError):
    """The mapping file does not match the supported format."""


@dataclass(frozen=True)
class Cell:
    name: str
    command: str
    selector: str


@dataclass(frozen=True)
class UpstreamCase:
    id: str
    path: str
    family: str
    capabilities: tuple[str, ...]
    deadline_seconds: int
    gate_class: str
    eligibility: str
    reason: str
    family_paths: tuple[str, ...]
    sha256: str | None = None


@dataclass(frozen=True)
class UpstreamManifest:
    pin: str
    abi_pin: str
    cases: tuple[UpstreamCase, ...]


@dataclass(frozen=True)
class Plan:
    cells: tuple[Cell, ...]
    uncovered: tuple[str, ...]
    unclassified: tuple[str, ...]
    not_live: tuple[str, ...]
    upstream_cases: tuple[UpstreamCase, ...] = ()
    upstream_runner: Cell | None = None