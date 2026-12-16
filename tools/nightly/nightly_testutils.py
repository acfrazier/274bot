"""Shared helpers for the nightly test suite.

These guards protect the real checkout from self-update tests and provide the
small git/echo fixtures several nightly test files otherwise duplicate.
"""

from __future__ import annotations

import os
import socket
import subprocess
import tempfile
from pathlib import Path
from unittest import mock

_THROWAWAY_ROOT = Path(tempfile.gettempdir()).resolve()


def record_real_checkout_state(repo: Path):
    """HEAD, branch and worktree state of `repo`, or `None` off a checkout."""
    try:
        head = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"],
                              capture_output=True, text=True, check=True).stdout.strip()
        branch = subprocess.run(["git", "-C", str(repo), "branch", "--show-current"],
                                capture_output=True, text=True, check=True).stdout.strip()
        porcelain = subprocess.run(["git", "-C", str(repo), "status", "--porcelain"],
                                   capture_output=True, text=True, check=True).stdout
    except (subprocess.SubprocessError, OSError):
        return None
    return (head, branch, porcelain)


def assert_real_checkout_unchanged(before, repo: Path) -> None:
    after = record_real_checkout_state(repo)
    if after != before:
        raise AssertionError(
            f"a test touched the real checkout {repo}: before={before!r} after={after!r}")


def throwaway_only_self_update(real_fn, repo, *args, **kwargs):
    """Guard that only throwaway repos may be self-updated."""
    if not Path(repo).resolve().is_relative_to(_THROWAWAY_ROOT):
        raise AssertionError(
            f"refusing to self-update {repo}: tests only update throwaway repos "
            f"they create under {_THROWAWAY_ROOT}")
    return real_fn(repo, *args, **kwargs)


def enable_update_env(testcase) -> None:
    """Opt a test case into the update path: `NIGHTLY_SELF_UPDATE=1`."""
    patcher = mock.patch.dict(os.environ)
    patcher.start()
    testcase.addCleanup(patcher.stop)
    for key in ("NIGHTLY_SELF_UPDATE_DONE", "NIGHTLY_SELF_UPDATE_FROM"):
        os.environ.pop(key, None)
    os.environ["NIGHTLY_SELF_UPDATE"] = "1"


def make_branch_repo(git, root: Path, name: str, *, branch: str = "dev",
                     files: dict | None = None, message: str = "init",
                     user: str = "nightly-test",
                     email: str = "nightly@example.invalid") -> Path:
    """A git repo with `files` committed on `branch` (branch-list test helper)."""
    repo = root / name
    repo.mkdir(parents=True)
    git("init", "-q", cwd=repo)
    git("symbolic-ref", "HEAD", f"refs/heads/{branch}", cwd=repo)
    for relative, text in (files or {"seed.txt": "seed\n"}).items():
        path = repo / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    git("add", ".", cwd=repo)
    git("-c", f"user.name={user}", "-c", f"user.email={email}",
        "commit", "-qm", message, cwd=repo)
    return repo


def echo_socket(conn: socket.socket) -> None:
    try:
        while True:
            data = conn.recv(65536)
            if not data:
                return
            conn.sendall(data)
    except OSError:
        return
    finally:
        conn.close()


def accept_loop(listener: socket.socket, stopping, on_accept) -> None:
    while not stopping.is_set():
        try:
            conn, _addr = listener.accept()
        except socket.timeout:
            continue
        except OSError:
            return
        on_accept(conn)
