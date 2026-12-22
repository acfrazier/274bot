"""Reading and validating the small map.toml subset used by the live map."""
from __future__ import annotations

import ast
from pathlib import Path
from typing import Any

from live_map_lib.cells import _cell_fields, _cell_registry, _not_live_reason
from live_map_lib.constants import MAP_PATH
from live_map_lib.model import MapError
from live_map_lib.repocheck import repo_files, stale_globs


def _quote_step(char: str, escaped: bool) -> tuple[bool, bool]:
    """Advance the in-string state over one character of a quoted array item."""
    if escaped:
        return True, False
    if char == "\\":
        return True, True
    if char == '"':
        return False, False
    return True, False


def _bracket_step(char: str, depth: int) -> tuple[bool, int]:
    """Advance array nesting depth; the first item is the closed flag."""
    if char == "[":
        return False, depth + 1
    if char == "]":
        depth -= 1
        return depth == 0, depth
    return False, depth


def _array_end(text: str) -> bool:
    """Return true when a possibly multiline array has closed."""
    quote = False
    escaped = False
    depth = 0
    for char in text:
        if quote:
            quote, escaped = _quote_step(char, escaped)
            continue
        if char == '"':
            quote = True
            continue
        closed, depth = _bracket_step(char, depth)
        if closed:
            return True
    return False


class _TomlTable:
    """The line-oriented TOML subset reader shared by every map section."""

    def __init__(self, lines: list[str]) -> None:
        self.lines = lines
        self.index = 0
        self.data: dict[str, Any] = {"cover": []}
        self.section: dict[str, Any] | None = None

    def at_end(self) -> bool:
        return self.index >= len(self.lines)

    def peek(self) -> str:
        return self.lines[self.index].strip()

    def advance(self) -> str:
        line = self.peek()
        self.index += 1
        return line

    def open_cover_table(self) -> None:
        cover: dict[str, Any] = {}
        self.data["cover"].append(cover)
        self.section = cover

    def open_named_section(self, line: str) -> None:
        name = line[1:-1]
        if name not in ("live", "not_live"):
            raise MapError(f"unsupported TOML section: {line}")
        self.section = {}
        self.data[name] = self.section

    def multiline_value(self, key: str, value: str) -> str:
        parts = [value]
        while not self.at_end() and not _array_end("\n".join(parts)):
            parts.append(self.lines[self.index])
            self.index += 1
        if not _array_end("\n".join(parts)):
            raise MapError(f"unterminated array for {key}")
        return "\n".join(parts)

    def store(self, line: str) -> None:
        if self.section is None or "=" not in line:
            raise MapError(f"invalid TOML line {self.index}: {line}")
        key, value = (part.strip() for part in line.split("=", 1))
        if value.startswith("[") and not _array_end(value):
            value = self.multiline_value(key, value)
        try:
            parsed = ast.literal_eval(value)
        except (SyntaxError, ValueError) as error:
            raise MapError(f"invalid value for {key}: {error}") from error
        self.section[key] = parsed

    def run(self) -> dict[str, Any]:
        while not self.at_end():
            line = self.advance()
            if not line or line.startswith("#"):
                continue
            if line == "[[cover]]":
                self.open_cover_table()
            elif line.startswith("[") and line.endswith("]"):
                self.open_named_section(line)
            else:
                self.store(line)
        return self.data


def _load_toml_310(path: Path) -> dict[str, Any]:
    """Read the small TOML subset used by map.toml on Python 3.10."""
    return _TomlTable(path.read_text(encoding="utf-8").splitlines()).run()


def load_map(path: Path = MAP_PATH, repo_root: Path | None = None) -> dict[str, Any]:
    try:
        import tomllib
    except ModuleNotFoundError:
        raw = _load_toml_310(path)
    else:
        with path.open("rb") as stream:
            raw = tomllib.load(stream)
    return validate_map(raw, repo_root)


def _validate_globs(globs: Any, label: str) -> None:
    if not isinstance(globs, list) or not globs:
        raise MapError(f"{label} must define at least one glob")
    if any(not isinstance(pattern, str) or not pattern or pattern.startswith("/") for pattern in globs):
        raise MapError(f"{label} has an invalid relative glob")


def _validate_section(raw: dict[str, Any], section_name: str) -> None:
    section = raw[section_name]
    allowed = {"globs"} if section_name == "live" else {"globs", "exceptions"}
    if not isinstance(section, dict) or "globs" not in section or set(section) - allowed:
        raise MapError(f"[{section_name}] has invalid fields")
    _validate_globs(section["globs"], section_name)
    if "exceptions" in section:
        _validate_globs(section["exceptions"], f"{section_name}.exceptions")


def _validate_cover_row(raw: dict[str, Any], index: int) -> None:
    row = raw["cover"][index]
    label = f"cover row {index + 1}"
    if not isinstance(row, dict) or set(row) != {"globs", "cells"}:
        raise MapError(f"{label} must define globs and cells")
    _validate_globs(row["globs"], label)
    if not isinstance(row["cells"], list) or not row["cells"]:
        raise MapError(f"{label} must define at least one cell")
    for cell_spec in row["cells"]:
        if not isinstance(cell_spec, str):
            raise MapError(f"{label} has a cell that is not a string")
        _validate_cover_cell(cell_spec, label)


def _validate_cover_cell(cell_spec: str, label: str) -> None:
    cell = _cell_fields(cell_spec, label)
    reason = _not_live_reason(cell)
    if reason is not None:
        raise MapError(
            f"{label}: cell {cell.name!r} is not a live run: {reason}"
        )


def validate_map(raw: dict[str, Any], repo_root: Path | None = None) -> dict[str, Any]:
    """Validate the map shape; with `repo_root`, also reject globs that match no file."""
    if set(raw) != {"live", "not_live", "cover"}:
        raise MapError("map.toml must contain only live, not_live, and cover")
    for section_name in ("live", "not_live"):
        _validate_section(raw, section_name)
    if not isinstance(raw["cover"], list):
        raise MapError("cover must be an array of tables")
    for index in range(len(raw["cover"])):
        _validate_cover_row(raw, index)
    _cell_registry(raw)
    if repo_root is not None:
        stale = stale_globs(raw, repo_files(repo_root))
        if stale:
            raise MapError("map.toml globs match no file:\n  " + "\n  ".join(stale))
    return raw