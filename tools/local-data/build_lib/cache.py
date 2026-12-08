"""Content-addressed cache for the local-data bootstrap outputs.

The cache key is a fast deterministic SHA-256 over every input that decides
what the generator produces: the generator and game-data sources, the
nav-bake transitive sources, the selected revisions, and the exact
engine/content/catalog identities (git state, untracked files, and the
gitignored engine pack directories). On a hit the cached outputs are
restored into the worktree; on a miss the normal build runs and then
populates the cache atomically.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import uuid
from pathlib import Path

CACHE_SCHEMA = 2
BYPASS_VALUES = frozenset({"0", "off", "false", "none"})
MANIFEST_NAME = "manifest.json"
SHARED_CATALOG_NAMES = ("bank-catalog.json", "cook-catalog.json", "gather-catalog.json")

# Repo-relative directories whose contents decide the cache key.
KEY_DIR_INPUTS = (
    "tools/local-data",
    "tools/game-data",
    "crates/nav-bake/src",
    "crates/client-data/src",
    "crates/api/src",
    "crates/api/build_support",
    "crates/api-read/src",
    "crates/nav-planner/src",
    "crates/rs2vm/src",
    "vendor/fr-client-rust/crates/client/src",
)
# Repo-relative files whose contents decide the cache key.
KEY_FILE_INPUTS = (
    "crates/nav-bake/Cargo.toml",
    "crates/api/Cargo.toml",
    "crates/api/build.rs",
    "crates/api-read/Cargo.toml",
    "crates/nav-planner/Cargo.toml",
    "crates/nav-planner/build.rs",
    "crates/rs2vm/Cargo.toml",
    "vendor/fr-client-rust/crates/client/Cargo.toml",
    "Cargo.lock",
)


def cache_root(environment, cli_cache_dir=None):
    """Resolve the cache root directory, or None when the cache is bypassed.

    ``BOT_LOCAL_DATA_CACHE`` sets the root; the values ``0``, ``off``,
    ``false`` and ``none`` (case-insensitive) bypass the cache. Without it the
    root is ``$XDG_CACHE_HOME/274bot/local-data`` or ``~/.cache/274bot/local-data``.
    An explicit ``--cache-dir`` wins over the environment; ``--no-cache``
    bypasses regardless and is handled by the caller.
    """
    if cli_cache_dir is not None:
        return Path(cli_cache_dir).expanduser()
    configured = environment.get("BOT_LOCAL_DATA_CACHE")
    if configured:
        value = configured.strip()
        if value.lower() in BYPASS_VALUES:
            return None
        return Path(value).expanduser()
    xdg = environment.get("XDG_CACHE_HOME")
    if xdg:
        return Path(xdg).expanduser() / "274bot" / "local-data"
    return Path.home() / ".cache" / "274bot" / "local-data"


def _hash_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _tree_hash(root, *, exclude_parts=()):
    """SHA-256 over every file under root: relative path plus content digest."""
    if not root.is_dir():
        return None
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        if not path.is_file():
            continue
        if any(part in exclude_parts for part in relative.parts):
            continue
        digest.update(relative.as_posix().encode("utf-8"))
        digest.update(b"\0")
        digest.update(_hash_file(path).encode("ascii"))
        digest.update(b"\n")
    return digest.hexdigest()


def _git_identity(root):
    """HEAD, diff, and untracked-file digests of one git checkout."""

    def git(*args):
        result = subprocess.run(
            ["git", "-C", str(root), *args], check=True, capture_output=True
        )
        return result.stdout

    head = git("rev-parse", "HEAD").decode("utf-8", "replace").strip()
    status = git("status", "--porcelain").decode("utf-8", "replace")
    diff_digest = hashlib.sha256(git("diff", "HEAD")).hexdigest()
    untracked = [
        raw.decode("utf-8", "surrogateescape")
        for raw in git("ls-files", "--others", "--exclude-standard", "-z").split(b"\0")
        if raw
    ]
    untracked_digest = hashlib.sha256()
    for name in sorted(untracked):
        path = Path(root) / name
        untracked_digest.update(name.encode("utf-8", "surrogateescape"))
        untracked_digest.update(b"\0")
        untracked_digest.update(_hash_file(path).encode("ascii") if path.is_file() else b"-")
        untracked_digest.update(b"\n")
    return {
        "head": head,
        "status": status,
        "diff_sha256": diff_digest,
        "untracked_sha256": untracked_digest.hexdigest(),
    }


def _stat_walk(root):
    """Fast deterministic identity for a non-git tree.

    Hashes the sorted ``(relative path, size, mtime_ns)`` of every file.
    ``.git`` entries are excluded even when the git summary above failed.
    """
    entries = []
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        if ".git" in relative.parts or path.is_dir():
            continue
        try:
            info = path.stat()
        except OSError:
            entries.append((relative.as_posix(), None, None))
            continue
        entries.append((relative.as_posix(), info.st_size, info.st_mtime_ns))
    encoded = json.dumps({"entries": entries}, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def _pack_identity(root):
    """SHA-256 over the entire gitignored ``data/pack`` tree under one input root.

    Engine caches (``data/pack/client``), 274 config packs (``data/pack/config``),
    server packs (``data/pack/server``), and root pack files are gitignored, so
    git status/diffs never see them; hash every file under ``data/pack`` directly.
    """
    pack_root = Path(root) / "data/pack"
    entries = []
    if pack_root.is_dir():
        for path in sorted(pack_root.rglob("*")):
            if not path.is_file():
                continue
            entries.append(
                (
                    (Path("data/pack") / path.relative_to(pack_root)).as_posix(),
                    _hash_file(path),
                )
            )
    encoded = json.dumps({"packs": entries}, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def _path_identity(path):
    """Content identity of one input root.

    A git checkout contributes ``git rev-parse HEAD`` plus
    ``git status --porcelain`` plus SHA-256 digests of ``git diff HEAD``
    (staged and unstaged) and of every untracked non-ignored file's
    contents; anything else contributes the fast stat walk above.
    """
    path = Path(path).expanduser()
    if (path / ".git").exists():
        try:
            return {"git": _git_identity(path)}
        except (OSError, subprocess.CalledProcessError):
            pass
    return {"stat": _stat_walk(path)}


def cache_key(repo_root, environment, revisions):
    """Deterministic SHA-256 hex over every input that decides the outputs."""
    repo_root = Path(repo_root)
    identity = {
        "schema": CACHE_SCHEMA,
        "revisions": list(revisions),
        "sources": {
            relative: _tree_hash(
                repo_root / relative,
                exclude_parts=("__pycache__",) if relative == "tools/local-data" else (),
            )
            for relative in KEY_DIR_INPUTS
        },
        "files": {
            relative: _hash_file(repo_root / relative)
            if (repo_root / relative).is_file()
            else None
            for relative in KEY_FILE_INPUTS
        },
        "inputs": {},
    }
    for revision in revisions:
        identity["inputs"][revision] = {}
        for kind in ("ENGINE", "CONTENT"):
            root = Path(environment[f"GAME_DATA_{revision}_{kind}"]).expanduser()
            identity["inputs"][revision][kind.lower()] = _path_identity(root)
            identity["inputs"][revision][f"{kind.lower()}_packs"] = _pack_identity(root)

    encoded = json.dumps(identity, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def _belongs_to_revisions(game_data_dir, path, revisions):
    parts = path.relative_to(game_data_dir).parts
    return bool(parts) and (
        parts[0] in revisions
        or (len(parts) == 1 and parts[0] in SHARED_CATALOG_NAMES)
        or (len(parts) == 1 and parts[0].split(".")[0] in revisions)
    )


def collect_outputs(repo_root, revisions):
    """Every generated file the cache stores for ``revisions``.

    The generator always writes game data to ``crates/api/data/game-data``
    and the navigation payloads to ``target/local-data``. Only files that
    belong to ``revisions`` are collected: leftover files from a revision
    that was not selected (for example ``377.json`` or ``377/`` when 377 is
    not selected) are never stored into the cache entry.
    """
    repo_root = Path(repo_root)
    game_data_dir = repo_root / "crates/api/data/game-data"
    relative = []
    if game_data_dir.is_dir():
        for path in sorted(game_data_dir.rglob("*")):
            if path.is_file() and _belongs_to_revisions(game_data_dir, path, revisions):
                relative.append(path.relative_to(repo_root).as_posix())
    nav_root = repo_root / "target/local-data/nav"
    for revision in revisions:
        for name in ("274bot.navpack", "274bot.navflags"):
            if (nav_root / revision / name).is_file():
                relative.append(f"target/local-data/nav/{revision}/{name}")
    projection = repo_root / "target/local-data/prereq-crossings-289.json"
    if projection.is_file():
        relative.append("target/local-data/prereq-crossings-289.json")
    return sorted(set(relative))


def entry_files(entry):
    """Sorted repo-relative paths of every file in one cache entry.

    ``manifest.json`` is bookkeeping for verification, not a cached output.
    """
    if not entry.is_dir():
        return []
    return sorted(
        path.relative_to(entry).as_posix()
        for path in entry.rglob("*")
        if path.is_file() and path != entry / MANIFEST_NAME
    )


def _copy_into(destination, source_root, relative):
    """Copy one cached file into the worktree with a fresh current mtime.

    The destination is unlinked first so an existing hardlink is broken
    before the copy writes, and ``shutil.copyfile`` (never ``copy2``) gives
    the restored file a fresh mtime for Cargo's ``rerun-if-changed``.
    """
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.is_dir() and not destination.is_symlink():
        shutil.rmtree(destination)
    elif destination.exists() or destination.is_symlink():
        destination.unlink()
    shutil.copyfile(source_root / relative, destination)


def _read_manifest(entry):
    """Parse the entry's ``manifest.json``.

    None when missing, invalid, or written under another ``CACHE_SCHEMA``:
    entries from an older cache format (for example the schema-1 cook and
    gather catalogs) are never restored into a newer tree, and ``store``
    treats them as damaged and replaces them.
    """
    path = entry / MANIFEST_NAME
    if not path.is_file():
        return None
    try:
        manifest = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(manifest, dict) or not isinstance(manifest.get("files"), dict):
        return None
    if manifest.get("schema") != CACHE_SCHEMA:
        return None
    return manifest


def _manifest_matches(entry, manifest):
    """Whether every manifest file exists in the entry and matches its hash."""
    for relative, expected in manifest["files"].items():
        path = entry / relative
        if not path.is_file() or _hash_file(path) != expected:
            return False
    return True


def _prune_one(path, repo_root, files):
    """Remove one stale path; keep directories that still hold kept files."""
    if path.relative_to(repo_root).as_posix() in files:
        return
    if path.is_file() or path.is_symlink():
        path.unlink(missing_ok=True)
        return
    try:
        path.rmdir()
    except OSError:
        pass  # Still holds manifest-listed files; keep the directory.


def _prune_tree(directory, repo_root, files):
    """Unlink stale files under one tree, deepest first, then drop empty dirs."""
    paths = sorted(directory.rglob("*"), key=lambda path: len(path.parts), reverse=True)
    for path in paths:
        _prune_one(path, repo_root, files)


def _prune_stale_outputs(repo_root, revisions, files):
    """Remove stale generated files belonging to ``revisions`` not in ``files``.

    Unselected revisions (such as an existing ``377/`` tree during a 274+289
    restore) and unrelated siblings under ``target/local-data/`` are left
    untouched so a cache hit matches a cache miss.
    """
    game_data_dir = repo_root / "crates/api/data/game-data"
    if game_data_dir.is_dir():
        paths = sorted(
            game_data_dir.rglob("*"), key=lambda path: len(path.parts), reverse=True
        )
        for path in paths:
            if _belongs_to_revisions(game_data_dir, path, revisions):
                _prune_one(path, repo_root, files)
    nav_root = repo_root / "target/local-data/nav"
    for revision in revisions:
        rev_dir = nav_root / revision
        if rev_dir.is_dir():
            _prune_tree(rev_dir, repo_root, files)


def _replace_damaged_entry(entry):
    """Move an existing damaged entry aside under a unique name and delete it."""
    if not entry.exists():
        return
    damaged = entry.with_name(f"{entry.name}.damaged.{os.getpid()}.{uuid.uuid4().hex[:8]}")
    try:
        entry.rename(damaged)
    except FileNotFoundError:
        return
    shutil.rmtree(damaged, ignore_errors=True)


def restore(repo_root, root, entries):
    """Restore verified cached outputs into the worktree.

    The entry's ``manifest.json`` is checked first: every listed file must
    exist and match its SHA-256 hash, otherwise the whole restore fails and
    the caller can rebuild instead of shipping damaged data. Every file is
    copied before any stale-file cleanup, so a failed verification never
    removes worktree outputs. Stale files belonging to the entry's revisions
    that the manifest does not list are removed.
    """
    repo_root = Path(repo_root)
    manifest = _read_manifest(root)
    if manifest is None or not _manifest_matches(root, manifest):
        return False
    for relative in entries:
        _copy_into(repo_root / relative, root, relative)
    revisions = tuple(manifest.get("revisions") or ())
    _prune_stale_outputs(repo_root, revisions, manifest["files"])
    return True


def _publish_staging(staging, entry):
    try:
        os.replace(staging, entry)
    except OSError:
        # A concurrent process published the same key first; keep theirs.
        if not entry.exists():
            raise


def store(repo_root, root, entries, key, revisions):
    """Atomically populate ``<cache_root>/<key>`` with the given outputs.

    Files are copied into a staging directory inside the cache root with a
    ``manifest.json`` of their SHA-256 hashes, then the staging directory is
    moved into place with ``os.replace``. A valid existing entry wins: when
    another process already published the same key, that entry is kept and
    the staged copy is discarded. A damaged or legacy entry is moved aside
    and deleted before the fresh one is published.
    """
    entry = root / key
    existing = _read_manifest(entry)
    if existing is not None and _manifest_matches(entry, existing):
        return
    _replace_damaged_entry(entry)
    staging = Path(tempfile.mkdtemp(prefix=f".{key[:16]}.", dir=root))
    try:
        manifest = {"schema": CACHE_SCHEMA, "revisions": list(revisions), "files": {}}
        for relative in entries:
            target = staging / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(repo_root / relative, target)
            manifest["files"][relative] = _hash_file(target)
        (staging / MANIFEST_NAME).write_text(json.dumps(manifest, sort_keys=True))
        _publish_staging(staging, entry)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
