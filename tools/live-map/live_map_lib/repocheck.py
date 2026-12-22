"""Static checks of map.toml against the repository files on disk."""
from __future__ import annotations

from pathlib import Path
import re
import shlex
import subprocess
from typing import Any

from live_map_lib.cells import list_cells
from live_map_lib.globs import matches
from live_map_lib.model import MapError

_PACKAGE_NAME = re.compile(r'^\[package\]\s*\n(?:(?!\[).*\n)*?name\s*=\s*"([^"]+)"', re.MULTILINE)
_TEST_TABLE = re.compile(r"^\[\[test\]\]\s*\n((?:(?!\[).*\n?)*)", re.MULTILINE)
_TABLE_NAME = re.compile(r'^name\s*=\s*"([^"]+)"', re.MULTILINE)
_TABLE_PATH = re.compile(r'^path\s*=\s*"([^"]+)"', re.MULTILINE)
_WILDCARDS = "*?["


def repo_files(root: Path) -> list[str]:
    """Tracked and untracked-but-not-ignored files that exist in the work tree."""
    result = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=root,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise MapError(f"git ls-files failed: {result.stderr.strip() or result.returncode}")
    return sorted({path for path in result.stdout.split("\0") if path and (root / path).exists()})


def _literal_prefix(pattern: str) -> str:
    parts: list[str] = []
    for part in pattern.split("/"):
        if any(char in part for char in _WILDCARDS):
            break
        parts.append(part)
    return "/".join(parts)


def _matches_any_file(pattern: str, files: list[str], file_set: frozenset[str]) -> bool:
    if not any(char in pattern for char in _WILDCARDS):
        return pattern in file_set
    prefix = _literal_prefix(pattern)
    candidates = (path for path in files if path.startswith(f"{prefix}/")) if prefix else files
    return any(matches(path, pattern) for path in candidates)


def stale_globs(config: dict[str, Any], files: list[str]) -> list[str]:
    """Every map glob that matches no file, as `section: glob` lines."""
    file_set = frozenset(files)
    sections: list[tuple[str, list[str]]] = [
        ("live", config["live"]["globs"]),
        ("not_live", config["not_live"]["globs"]),
        ("not_live.exceptions", config["not_live"].get("exceptions", [])),
    ]
    sections += [(f"cover row {index + 1}", row["globs"]) for index, row in enumerate(config["cover"])]
    return [
        f"{section}: {pattern}"
        for section, globs in sections
        for pattern in globs
        if not _matches_any_file(pattern, files, file_set)
    ]


def _package_dirs(root: Path, files: list[str]) -> dict[str, str]:
    dirs: dict[str, str] = {}
    for path in files:
        if path.endswith("/Cargo.toml") and path.count("/") <= 2:
            found = _PACKAGE_NAME.search((root / path).read_text(encoding="utf-8"))
            if found:
                dirs[found.group(1)] = path.rsplit("/", 1)[0]
    return dirs


def _registered_test_paths(root: Path, package_dir: str) -> dict[str, str]:
    text = (root / package_dir / "Cargo.toml").read_text(encoding="utf-8")
    paths: dict[str, str] = {}
    for table in _TEST_TABLE.findall(text):
        name = _TABLE_NAME.search(table)
        explicit = _TABLE_PATH.search(table)
        if name:
            paths[name.group(1)] = f"{package_dir}/{explicit.group(1) if explicit else f'tests/{name.group(1)}.rs'}"
    return paths


def _option_values(tokens: list[str], flag: str) -> list[str]:
    return [tokens[index + 1] for index in range(len(tokens) - 1) if tokens[index] == flag]


def broken_test_targets(config: dict[str, Any], root: Path, files: list[str]) -> list[str]:
    """Cell `-p PKG --test NAME` selectors whose integration test file is gone."""
    file_set = frozenset(files)
    package_dirs = _package_dirs(root, files)
    registered: dict[str, dict[str, str]] = {}
    broken: list[str] = []
    for cell in list_cells(config):
        tokens = shlex.split(cell.selector)
        packages = _option_values(tokens, "-p") + _option_values(tokens, "--package")
        for target in _option_values(tokens, "--test"):
            package_dir = package_dirs.get(packages[0]) if packages else None
            if package_dir is None:
                broken.append(f"{cell.name}: --test {target} has no resolvable -p package")
                continue
            if package_dir not in registered:
                registered[package_dir] = _registered_test_paths(root, package_dir)
            paths = {
                registered[package_dir].get(target, f"{package_dir}/tests/{target}.rs"),
                f"{package_dir}/tests/{target}/main.rs",
            }
            if not paths & file_set:
                broken.append(f"{cell.name}: --test {target} has no file in {package_dir}/tests")
    return broken


def check_map(config: dict[str, Any], root: Path) -> list[str]:
    """All stale-glob and broken-test-target findings for the repo at `root`."""
    files = repo_files(root)
    return stale_globs(config, files) + broken_test_targets(config, root, files)
