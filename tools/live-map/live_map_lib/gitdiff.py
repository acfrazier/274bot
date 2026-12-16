"""Git diff expansion, including vendor/fr-client-rust gitlink changes."""
from __future__ import annotations

from pathlib import Path
import subprocess

from live_map_lib.constants import CLIENT_SUBMODULE_PATH, ROOT
from live_map_lib.model import MapError


def _git_output(repo: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        cwd=repo,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        detail = result.stderr.strip() or f"git exited {result.returncode}"
        raise MapError(f"git {' '.join(args)} failed: {detail}")
    return result.stdout


def _gitlink_commit(repo: Path, revision: str) -> str | None:
    output = _git_output(repo, "ls-tree", "-z", revision, "--", CLIENT_SUBMODULE_PATH)
    for entry in output.split("\0"):
        if not entry:
            continue
        metadata, path = entry.split("\t", 1)
        mode, kind, oid = metadata.split()
        if path == CLIENT_SUBMODULE_PATH and mode == "160000" and kind == "commit":
            return oid
    return None


def _submodule_commit_exists(repo: Path, submodule: Path, oid: str) -> None:
    result = subprocess.run(
        ["git", "-C", str(submodule), "cat-file", "-e", f"{oid}^{{commit}}"],
        cwd=repo,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise MapError(
            f"client submodule commit {oid} is missing locally; fetch it with: "
            f"git -C {CLIENT_SUBMODULE_PATH} fetch origin {oid}"
        )


def _submodule_changed_paths(repo: Path, submodule: Path, old: str | None, new: str | None) -> list[str]:
    if old is not None and new is not None:
        if old == new:
            return []
        changed = _git_output(
            repo,
            "-C",
            str(submodule),
            "diff",
            "--name-only",
            "--no-renames",
            old,
            new,
        )
    else:
        changed = _git_output(
            repo,
            "-C",
            str(submodule),
            "ls-tree",
            "-r",
            "--name-only",
            old or new or "",
        )
    return [
        path if path.startswith("crates/client/") else f"{CLIENT_SUBMODULE_PATH}/{path}"
        for path in changed.splitlines()
        if path
    ]


def _submodule_commit_paths(repo: Path, base: str, head: str) -> list[str]:
    old = _gitlink_commit(repo, base)
    new = _gitlink_commit(repo, head)
    if old is None and new is None:
        return []

    submodule = (repo / CLIENT_SUBMODULE_PATH).resolve()
    if not submodule.is_dir() or not (submodule / ".git").exists():
        raise MapError(
            f"client submodule is not initialized; run: "
            f"git submodule update --init {CLIENT_SUBMODULE_PATH}"
        )
    for oid in (old, new):
        if oid is None:
            continue
        _submodule_commit_exists(repo, submodule, oid)

    return _submodule_changed_paths(repo, submodule, old, new)


def diff_paths(diff_range: str, repo: Path = ROOT) -> list[str]:
    if diff_range.count("..") != 1 or diff_range.startswith("..") or diff_range.endswith("..") or "..." in diff_range:
        raise MapError("--diff needs one BASE..HEAD range")
    result = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", diff_range],
        cwd=repo,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        detail = result.stderr.strip() or f"git diff exited {result.returncode}"
        raise MapError(detail)
    base, head = diff_range.split("..")
    paths: list[str] = []
    for path in result.stdout.splitlines():
        paths.append(path)
        if path == CLIENT_SUBMODULE_PATH:
            paths.extend(_submodule_commit_paths(repo, base, head))
    return list(dict.fromkeys(paths))