"""Input-tree staging: the skip rules, the link-safe tree copy, and the read-only modes.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import os
import shutil
import stat
from pathlib import Path

import nightly_mac_guest

def is_within(path: Path, parent: Path) -> bool:
    try:
        path.relative_to(parent)
        return True
    except ValueError:
        return False



def should_skip(kind: str, relative: Path, name: str) -> bool:
    parts = relative.parts + (name,)
    common = {".git", ".DS_Store", "__pycache__", ".pytest_cache", ".mypy_cache",
              ".ruff_cache", ".cache", "node_modules", "target", ".worktrees"}
    if kind == "runner":
        skip = name in common or name == ".venv" or name.endswith(".pyc")
    elif kind == "catalog":
        skip = (name in common or name == ".claude" or
                (len(parts) >= 2 and parts[-2:] == (".claude", "worktrees")))
    elif kind == "engine":
        skip = _engine_skip(name, parts)
    elif kind == "purged":
        skip = name in common
    elif kind in ("snapshot", "fixtures"):
        skip = name in {".DS_Store", ".git", "__pycache__"}
    else:
        skip = False
    return skip


def _engine_skip(name: str, parts) -> bool:
    if name in {".git", ".git-head", ".DS_Store", "runtime", "node_modules"}:
        return True
    # The engine reads packed server maps from this runtime artifact directory.
    if name == ".cache" and parts not in (("engine", "data", "pack", ".cache"), ("data", "pack", ".cache")):
        return True
    if name.startswith("db.sqlite"):
        return True
    return parts[:3] == ("engine", "data", "players") or parts[:2] == ("data", "players")



def copy_tree(source: Path, destination: Path, *, kind: str) -> None:
    """Copy one input tree without following links outside its source root."""
    source = source.resolve(strict=True)
    if not source.is_dir():
        raise nightly_mac_guest.NightlyError(f"input is not a directory: {source}")
    if destination.exists() or destination.is_symlink():
        raise nightly_mac_guest.NightlyError(f"staging destination already exists: {destination}")
    destination.mkdir(parents=True)

    def copy_entry(src: Path, dst: Path, relative: Path) -> None:
        name = src.name
        if nightly_mac_guest.should_skip(kind, relative.parent, name):
            return
        info = os.lstat(str(src))
        if stat.S_ISLNK(info.st_mode):
            raw_target = os.readlink(str(src))
            target = (src.parent / raw_target).resolve(strict=False)
            if not nightly_mac_guest.is_within(target, source):
                raise nightly_mac_guest.NightlyError(f"input symlink escapes {source}: {src} -> {raw_target}")
            staged_target = destination / target.relative_to(source)
            link_target = os.path.relpath(str(staged_target), str(dst.parent))
            os.symlink(link_target, str(dst))
            return
        if stat.S_ISDIR(info.st_mode):
            dst.mkdir()
            for child in sorted(src.iterdir(), key=lambda item: item.name):
                copy_entry(child, dst / child.name, relative / child.name)
            shutil.copystat(str(src), str(dst), follow_symlinks=False)
            return
        if stat.S_ISREG(info.st_mode):
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(str(src), str(dst), follow_symlinks=False)
            return
        raise nightly_mac_guest.NightlyError(f"unsupported file type in input: {src}")

    for entry in sorted(source.iterdir(), key=lambda item: item.name):
        copy_entry(entry, destination / entry.name, Path(entry.name))



def make_readonly(root: Path) -> None:
    for directory, names, files in os.walk(str(root), topdown=True, followlinks=False):
        base = Path(directory)
        for name in list(names):
            path = base / name
            if path.is_symlink():
                names.remove(name)
                continue
            mode = stat.S_IMODE(os.lstat(str(path)).st_mode)
            os.chmod(str(path), (mode & 0o555) | 0o555)
        for name in files:
            path = base / name
            if path.is_symlink():
                continue
            mode = stat.S_IMODE(os.lstat(str(path)).st_mode)
            os.chmod(str(path), (mode & 0o555) | 0o444)
    if not root.is_symlink():
        mode = stat.S_IMODE(os.lstat(str(root)).st_mode)
        os.chmod(str(root), (mode & 0o555) | 0o555)



def make_writable_and_remove(root: Path) -> None:
    if not root.exists() and not root.is_symlink():
        return
    if root.is_symlink() or not root.is_dir():
        root.unlink(missing_ok=True)
        return
    _chmod_tree_writable(root)
    mode = stat.S_IMODE(os.lstat(str(root)).st_mode)
    os.chmod(str(root), mode | 0o700)
    shutil.rmtree(str(root), ignore_errors=False)


def _chmod_tree_writable(root: Path) -> None:
    for directory, names, files in os.walk(str(root), topdown=True, followlinks=False):
        base = Path(directory)
        for name in names + files:
            _chmod_writable(base / name)


def _chmod_writable(path: Path) -> None:
    if path.is_symlink():
        return
    try:
        os.chmod(str(path), stat.S_IMODE(os.lstat(str(path)).st_mode) | 0o700)
    except OSError:
        pass
