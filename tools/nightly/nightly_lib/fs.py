"""Filesystem helpers: text IO, the junction-aware rmtree, hashes and manifests.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def rtext(path: Path) -> str:
    return path.read_text(encoding="utf-8", errors="replace")


def wtext(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")


def _kind(info: os.stat_result, link: bool) -> str:
    """"link", "dir" or "file" for one `lstat` result.

    `link` is the caller's symlink and junction check. A directory with the
    Windows reparse-point bit is a link too. The disk code never walks into
    a link, never measures what it points to and never changes its
    permissions. It removes the link itself.
    """
    if link or run_nightly.stat.S_ISLNK(info.st_mode):
        return "link"
    if run_nightly.stat.S_ISDIR(info.st_mode):
        if getattr(info, "st_file_attributes", 0) & run_nightly._REPARSE_POINT:
            return "link"
        return "dir"
    return "file"


def _path_kind(path: Path) -> tuple[str, os.stat_result]:
    isjunction = getattr(run_nightly.os.path, "isjunction", None)
    info = run_nightly.os.lstat(path)
    return run_nightly._kind(info, run_nightly.os.path.islink(path) or bool(isjunction and isjunction(path))), info


def _entry_kind(entry: os.DirEntry) -> tuple[str, os.stat_result]:
    is_junction = getattr(entry, "is_junction", None)
    info = entry.stat(follow_symlinks=False)
    return run_nightly._kind(info, entry.is_symlink() or bool(is_junction and is_junction())), info


def _report_or_raise(onerror: Callable[[OSError], None] | None, error: OSError) -> None:
    """Hand `error` to `onerror`; with no reporter, raise it."""
    if onerror is None:
        raise error
    onerror(error)


def _walk(top: Path, top_info: os.stat_result, *, prepare: Callable[[Path], None] | None = None,
          onerror: Callable[[OSError], None] | None = None
          ) -> Iterator[tuple[Path, str, os.stat_result]]:
    """Yield each entry under the real directory `top`, then `top` itself.

    This is the one traversal that `dir_size` and `rmtree` share. Each item
    is `(path, kind, lstat result)`, with kind "link", "dir" or "file" (see
    `_kind`). A directory comes after everything in it, so the caller can
    remove each item when it arrives. The walk goes only into real
    directories. A symlink or a junction comes out as one "link" item and
    the walk never goes into it, so every item is inside `top`.

    `prepare(folder)` runs on each real directory before the walk lists it.
    An error from `prepare`, from a listing or from an `lstat` goes to
    `onerror`, and the walk continues without that part. With no `onerror`
    the error is raised. An entry that is gone before the walk reaches it
    is skipped.
    """
    def listing(folder: Path) -> Iterator[os.DirEntry]:
        try:
            if prepare is not None:
                prepare(folder)
            with run_nightly.os.scandir(folder) as entries:
                return iter(list(entries))
        except FileNotFoundError:
            return iter(())
        except OSError as error:
            _report_or_raise(onerror, error)
            return iter(())

    # An explicit stack, so a deep tree cannot raise RecursionError.
    stack = [(top, top_info, listing(top))]
    while stack:
        folder, info, entries = stack[-1]
        entry = next(entries, None)
        if entry is None:
            stack.pop()
            yield folder, "dir", info
            continue
        path = run_nightly.Path(entry.path)
        try:
            kind, child_info = run_nightly._entry_kind(entry)
        except FileNotFoundError:
            continue
        except OSError as error:
            _report_or_raise(onerror, error)
            continue
        if kind == "dir":
            stack.append((path, child_info, listing(path)))
        else:
            yield path, kind, child_info


def _add_permissions(path: Path, bits: int) -> None:
    """Add `bits` to the mode of one real file or directory.

    `lstat` decides what `path` is. A link is refused, so a fix never goes
    through a symlink or a junction to the thing that it points to. The
    callers pass only `rmtree`'s own path or paths that `_walk` reached, so
    every fix is inside the tree that is being removed. Bits are only
    added, never taken away.
    """
    kind, info = run_nightly._path_kind(path)
    if kind == "link":
        raise OSError(f"refusing to change permissions through a link: {path}")
    mode = run_nightly.stat.S_IMODE(info.st_mode)
    if mode & bits == bits:
        return
    if run_nightly.os.chmod in run_nightly.os.supports_follow_symlinks:
        run_nightly.os.chmod(path, mode | bits, follow_symlinks=False)
    else:
        run_nightly.os.chmod(path, mode | bits)


def _make_listable(folder: Path) -> None:
    # Owner read, write and search: list the folder and remove its entries.
    run_nightly._add_permissions(folder, run_nightly.stat.S_IRWXU)


def _remove_link(path: Path, info: os.stat_result) -> None:
    """Remove a symlink or a junction itself, never the thing it points to."""
    if run_nightly.stat.S_ISDIR(info.st_mode):
        # A Windows junction or another directory reparse point. rmdir
        # removes only the link. It never removes the contents of a folder.
        run_nightly.os.rmdir(path)
    else:
        run_nightly.os.unlink(path)


def _remove_file(path: Path) -> None:
    try:
        run_nightly.os.unlink(path)
    except FileNotFoundError:
        return
    except OSError:
        # Windows refuses to unlink a read-only file (git's object files).
        # Add owner write and try once more.
        run_nightly._add_permissions(path, run_nightly.stat.S_IWRITE)
        run_nightly.os.unlink(path)


def _remove_item(item: Path, item_kind: str, item_info, failures: list[OSError]) -> None:
    """Remove one walked entry; a missing entry ends it, an OSError joins `failures`."""
    try:
        if item_kind == "link":
            run_nightly._remove_link(item, item_info)
        elif item_kind == "file":
            run_nightly._remove_file(item)
        else:
            run_nightly.os.rmdir(item)
    except FileNotFoundError:
        pass
    except OSError as error:
        failures.append(error)


def rmtree(path: Path) -> None:
    """Remove a file, a link or a directory tree.

    The removal uses `_walk`, so it never goes into a symlink or a junction,
    at the top or nested. Each link is removed as a link, and nothing
    outside `path` is changed or removed. Each real directory gets owner
    read, write and search before the walk lists it. A file that cannot be
    unlinked gets owner write and one more try. The removal continues past
    a failure and removes what it can. Raise one OSError when any part
    could not be removed. Return only when `path` no longer exists.
    """
    try:
        kind, info = run_nightly._path_kind(path)
    except FileNotFoundError:
        return
    failures: list[OSError] = []
    if kind == "dir":
        items = run_nightly._walk(path, info, prepare=run_nightly._make_listable, onerror=failures.append)
    else:
        items = iter([(path, kind, info)])
    for item, item_kind, item_info in items:
        _remove_item(item, item_kind, item_info, failures)
    if failures:
        raise OSError(f"could not remove {path}: {failures[0]}")
    if run_nightly.os.path.lexists(path):
        raise OSError(f"could not remove {path}: the path still exists")


def read_list(path: Path) -> list[str]:
    rows = []
    for line in run_nightly.rtext(path).splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            rows.append(line)
    return rows


def cells_file_path(arg: Path | None, env: str | None) -> Path | None:
    """The cells file named by `--cells-file` or NIGHTLY_CELLS_FILE, if any.

    A relative path is read beside this script, so a guest's settings file
    can name a committed list (`cells-274.conf`) without a guest path.
    """
    raw = arg if arg is not None else (run_nightly.Path(env) if env else None)
    if raw is None:
        return None
    return raw if raw.is_absolute() else run_nightly.HERE / raw


def read_skips(path: Path) -> dict[str, str]:
    skips = {}
    for row in run_nightly.read_list(path):
        name, _, reason = row.partition(" ") if " " in row else row.partition("\t")
        skips[name.strip()] = reason.strip() or "listed in skip.conf"
    return skips


def slug(branch: str) -> str:
    return run_nightly.re.sub(r"[^A-Za-z0-9._-]", "-", branch)


def sha256(path: Path) -> str:
    digest = run_nightly.hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def proxy_identity(proxy: Path) -> str:
    """The latency proxy's identity: the sha256 of latency_proxy.py alone when it has no
    latency_proxy_lib package beside it, else one digest over the file and every package module."""
    modules = sorted((proxy.parent / "latency_proxy_lib").glob("*.py"))
    if not modules:
        return run_nightly.sha256(proxy)
    digest = run_nightly.hashlib.sha256()
    for path in [proxy, *modules]:
        digest.update(f"{path.relative_to(proxy.parent).as_posix()}\0{run_nightly.sha256(path)}\n".encode("utf-8"))
    return digest.hexdigest()


def write_source_manifest(run_dir: Path) -> None:
    """Write hashes for every regular run file before publishing DONE."""
    files = sorted(
        (path for path in run_dir.rglob("*") if path.is_file() and not path.is_symlink()
         and path.name != "SHA256SUMS"),
        key=lambda path: path.relative_to(run_dir).as_posix(),
    )
    rows = [f"{run_nightly.sha256(path)}  {path.relative_to(run_dir).as_posix()}" for path in files]
    run_nightly.wtext(run_dir / "SHA256SUMS", "\n".join(rows) + "\n")


def _tree_sha256(root: Path, *, excluded: tuple[str, ...] = (),
                 ignored_names: tuple[str, ...] = (".git", ".DS_Store", "__pycache__",
                                                    "node_modules", "runtime", "target")) -> str:
    """Hash file names and bytes in a tree, following only contained input symlinks."""
    root = run_nightly.Path(root)
    digest = run_nightly.hashlib.sha256()
    if not root.exists() and not root.is_symlink():
        raise FileNotFoundError(f"local-data input does not exist: {root}")

    def excluded_path(relative: Path) -> bool:
        if any(part in ignored_names or part.startswith("db.sqlite") for part in relative.parts):
            return True
        value = relative.as_posix()
        return any(value == prefix or value.startswith(prefix + "/") for prefix in excluded)

    def record(kind: bytes, relative: Path, extra: bytes = b"") -> None:
        name = relative.as_posix().encode("utf-8")
        digest.update(kind)
        digest.update(len(name).to_bytes(4, "big"))
        digest.update(name)
        digest.update(len(extra).to_bytes(8, "big"))
        digest.update(extra)

    def file_bytes(path: Path) -> None:
        with path.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1 << 20), b""):
                digest.update(chunk)

    def follow_link(child: Path, relative: Path, ancestors: frozenset[Path]) -> None:
        target = child.resolve(strict=True)
        record(b"L", relative, run_nightly.os.readlink(child).encode("utf-8"))
        if target.is_file():
            record(b"F", relative, target.stat().st_size.to_bytes(8, "big"))
            file_bytes(target)
        elif target.is_dir():
            visit(target, relative, ancestors)
        else:
            raise RuntimeError(f"unsupported local-data input link: {child}")

    def visit(directory: Path, prefix: Path, ancestors: frozenset[Path]) -> None:
        resolved = directory.resolve(strict=True)
        if resolved in ancestors:
            raise RuntimeError(f"circular symlink in local-data input tree: {directory}")
        ancestors = ancestors | {resolved}
        for child in sorted(directory.iterdir(), key=lambda path: path.name):
            relative = prefix / child.name
            if excluded_path(relative):
                continue
            info = child.lstat()
            if run_nightly.stat.S_ISLNK(info.st_mode):
                follow_link(child, relative, ancestors)
            elif run_nightly.stat.S_ISDIR(info.st_mode):
                record(b"D", relative)
                visit(child, relative, ancestors)
            elif run_nightly.stat.S_ISREG(info.st_mode):
                record(b"F", relative, info.st_size.to_bytes(8, "big"))
                file_bytes(child)
            else:
                raise RuntimeError(f"unsupported local-data input file: {child}")

    if root.is_file():
        record(b"F", run_nightly.Path(root.name), root.stat().st_size.to_bytes(8, "big"))
        file_bytes(root)
    elif root.is_dir():
        visit(root, run_nightly.Path(), frozenset())
    else:
        raise RuntimeError(f"local-data input is not a file or directory: {root}")
    return digest.hexdigest()


def prune_local_data_cache() -> None:
    cache_root = run_nightly.ROOT / "local-data-cache"
    if not cache_root.is_dir():
        return
    keep = max(0, run_nightly.KEEP_LOCAL_DATA_CACHE)
    stale_tmp_cutoff = run_nightly.time.time() - 86400
    entries = []
    for entry in cache_root.iterdir():
        if not entry.is_dir():
            continue
        if entry.name.startswith("."):
            if entry.stat().st_mtime < stale_tmp_cutoff:
                run_nightly.rmtree(entry)
                run_nightly.log(f"pruned stale local-data-cache staging dir {entry.name}")
            continue
        entries.append(entry)
    entries.sort(key=lambda p: p.stat().st_mtime, reverse=True)
    for entry in entries[keep:]:
        run_nightly.rmtree(entry)
        run_nightly.log(f"pruned local-data-cache entry {entry.name} (keeping {keep} newest)")


def prune_local() -> None:
    cutoff = run_nightly.time.time() - run_nightly.KEEP_DAYS * 86400
    runs = run_nightly.runs_root()
    for entry in runs.iterdir() if runs.is_dir() else []:
        if (entry.is_dir() and not entry.name.startswith(".")
                and entry.name.endswith(run_nightly.RUN_SUFFIX) and entry.stat().st_mtime < cutoff):
            run_nightly.rmtree(entry)
            run_nightly.log(f"pruned local run {entry.name} (older than {run_nightly.KEEP_DAYS} days; the archive keeps it)")
    prune_local_data_cache()
