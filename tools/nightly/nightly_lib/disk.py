"""The disk guard: sizes, free space and the per-branch target cap.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def fmt_gb(nbytes: int) -> str:
    return f"{nbytes / run_nightly.GB:.1f}"


def dir_size(path: Path) -> int:
    """Total size of the real files under `path` in bytes; 0 when it does not exist.

    The size comes from `_walk`, the same traversal that `rmtree` uses. It
    never follows a symlink or a junction. A link counts as 0 bytes, at the
    top or nested, and the thing that it points to is not measured. Raise
    OSError when any part of the tree cannot be listed or measured. A
    partial total is never returned as if it were the true size.
    """
    try:
        kind, info = run_nightly._path_kind(path)
    except FileNotFoundError:
        return 0
    if kind == "link":
        return 0
    if kind == "file":
        return info.st_size
    return sum(item_info.st_size for _item, item_kind, item_info in run_nightly._walk(path, info)
               if item_kind == "file")


def free_bytes(path: Path) -> int:
    """Free space on the drive that holds `path` (or its nearest existing parent)."""
    probe = path
    while not probe.exists() and probe.parent != probe:
        probe = probe.parent
    return run_nightly.shutil.disk_usage(probe).free


def _size_or_none(size_of, target: Path) -> int | None:
    """`size_of(target)`, or None when the size cannot be read."""
    try:
        return size_of(target)
    except OSError:
        return None


def _drop_over_cap(targets: list[Path], cap_bytes: int, size_of, drop) -> None:
    """Remove each target that is over the cap or whose size cannot be read."""
    for target in targets:
        if cap_bytes <= 0 or not run_nightly.os.path.lexists(target):
            continue
        size = _size_or_none(size_of, target)
        if size is None:
            drop(target, None, "size could not be read, counted as over the cap")
        elif size > cap_bytes:
            drop(target, size, "over the cap")


def disk_guard(targets: list[Path], cap_bytes: int | None = None, min_free_bytes: int | None = None,
               *, size_of=None, free_of=None, remove=None) -> str | None:
    """Keep the Cargo target directories from filling the disk.

    Remove a target that is bigger than the cap (`NIGHTLY_TARGET_CAP_GB`).
    A target whose size cannot be read completely counts as bigger than
    the cap and is removed too. The target folders are disposable Cargo
    output, and a partial size must never keep an over-cap folder alive.
    If the drive then still has less free space than the floor
    (`NIGHTLY_MIN_FREE_GB`), remove the remaining targets too, the first one
    first. Return the reason the night is UNAVAILABLE when free space is
    still below the floor after that, else None. A cap or floor of 0 turns
    that check off (the Linux defaults, so nothing is measured or removed).
    Raise OSError when a removal fails or leaves the target in place.
    `guard_disk` turns that error into an UNAVAILABLE night.
    """
    if cap_bytes is None:
        cap_bytes = run_nightly.TARGET_CAP_GB * run_nightly.GB
    if min_free_bytes is None:
        min_free_bytes = run_nightly.MIN_FREE_GB * run_nightly.GB
    if cap_bytes <= 0 and min_free_bytes <= 0:
        return None
    size_of = size_of or run_nightly.dir_size
    free_of = free_of or run_nightly.free_bytes
    remove = remove or run_nightly.rmtree
    free = free_of(targets[0])
    removed: set[Path] = set()

    cap_text = f"{run_nightly.fmt_gb(cap_bytes)} GB" if cap_bytes > 0 else "off"
    floor_text = f"{run_nightly.fmt_gb(min_free_bytes)} GB" if min_free_bytes > 0 else "off"

    def drop(target: Path, size: int | None, why: str) -> None:
        nonlocal free
        before = free
        remove(target)
        if run_nightly.os.path.lexists(target):
            raise OSError(f"disk guard could not remove {target}: the path still exists")
        removed.add(target)
        free = free_of(target)
        size_text = f"{run_nightly.fmt_gb(size)} GB" if size is not None else "unknown"
        run_nightly.log(f"disk guard: removed {target} ({why}: size {size_text}, cap {cap_text}, "
            f"free {run_nightly.fmt_gb(before)} -> {run_nightly.fmt_gb(free)} GB, floor {floor_text})")

    _drop_over_cap(targets, cap_bytes, size_of, drop)
    for target in targets:
        if min_free_bytes <= 0 or free >= min_free_bytes:
            break
        if target not in removed and run_nightly.os.path.lexists(target):
            drop(target, _size_or_none(size_of, target), "free space below the floor")
    if min_free_bytes > 0 and free < min_free_bytes:
        return (f"not enough free disk space: {run_nightly.fmt_gb(free)} GB free on the drive that holds "
                f"{targets[0]}, the floor is {run_nightly.fmt_gb(min_free_bytes)} GB (NIGHTLY_MIN_FREE_GB); "
                "nothing was built")
    return None


def tree_path(branch: str) -> Path:
    """The branch's one stable tree path, the same every night."""
    return run_nightly.ROOT / "trees" / run_nightly.slug(branch)


def branch_targets(branch: str) -> list[Path]:
    """The Cargo target directories of one branch: CI lanes, release build, nav bootstrap."""
    targets = run_nightly.ROOT / "target"
    return [targets / f"{run_nightly.slug(branch)}-ci", targets / run_nightly.slug(branch), targets / "navskip"]


def guard_disk(branch: str, primary: Path) -> str | None:
    """`disk_guard` over the branch's targets, the next step's target (`primary`) first.

    A guard error (for example a target folder that cannot be removed)
    fails closed: the night is UNAVAILABLE with that reason instead of
    building into a disk the guard could not measure or clear.
    """
    try:
        return run_nightly.disk_guard([primary] + [target for target in run_nightly.branch_targets(branch) if target != primary])
    except OSError as error:
        return f"disk guard failed: {error}; nothing was built"
