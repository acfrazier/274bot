"""Glob matching for map paths, with memoized component matching."""
from __future__ import annotations

from fnmatch import fnmatchcase
from functools import lru_cache
from pathlib import Path


@lru_cache(maxsize=4096)
def _match_parts(path_parts: tuple[str, ...], pattern_parts: tuple[str, ...], pi: int = 0, gi: int = 0) -> bool:
    if gi == len(pattern_parts):
        return pi == len(path_parts)
    if pattern_parts[gi] == "**":
        return _match_parts(path_parts, pattern_parts, pi, gi + 1) or (
            pi < len(path_parts) and _match_parts(path_parts, pattern_parts, pi + 1, gi)
        )
    return pi < len(path_parts) and fnmatchcase(path_parts[pi], pattern_parts[gi]) and _match_parts(
        path_parts, pattern_parts, pi + 1, gi + 1
    )


def matches(path: str, pattern: str) -> bool:
    normalized = Path(path).as_posix()
    if normalized.startswith("/") or normalized == ".." or normalized.startswith("../"):
        return False
    return _match_parts(tuple(normalized.split("/")), tuple(pattern.split("/")))


def matches_any(path: str, globs: list[str]) -> bool:
    return any(matches(path, pattern) for pattern in globs)