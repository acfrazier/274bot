"""Host path defaults, port rewriting, and unpack-source staging."""
from __future__ import annotations

import hashlib
import os
import re
import shutil
from pathlib import Path

import live_map
from run_cells_lib.constants import (
    _HTTP_ENV_RE,
    _HTTP_FLAG_RE,
    _PORT_ENV_RE,
    _PORT_FLAG_RE,
)


def _hash_one_file(digest, source: Path, root: str, name: str, names: list[str]) -> None:
    full = Path(root) / name
    try:
        stat = full.stat()
    except OSError:
        return
    relative = full.relative_to(source).as_posix()
    names.append(relative)
    digest.update(relative.encode("utf-8"))
    digest.update(str(stat.st_size).encode("utf-8"))


def _walk_files(source: Path, digest) -> list[str]:
    names: list[str] = []
    for root, dirs, files in os.walk(source):
        dirs.sort()
        for name in sorted(files):
            _hash_one_file(digest, source, root, name, names)
    return names


def hash_unpack_source(source: Path) -> str:
    digest = hashlib.sha256()
    names = _walk_files(source, digest)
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