"""Git helpers: commit lookups plus the tool and checkout integrity gates."""

import re
import subprocess
from pathlib import Path

from release_lib.common import ReleaseError, run
from release_lib.constants import FULL_COMMIT

__all__ = [
    "run_git",
    "require_committed_tools",
    "require_commit",
    "client_commit_at",
    "version_at",
    "release_name_at",
]


def run_git(repo, *arguments):
    return run(["git", "-C", Path(repo), *arguments], capture=True)


def _committed_bytes(repo, commit, relative):
    result = subprocess.run(
        ["git", "-C", str(repo), "show", f"{commit}:{relative}"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if result.returncode:
        raise ReleaseError(f"{commit} does not contain {relative}")
    return result.stdout


def _worker_tool_paths(repo, commit):
    """The release facade, its Windows transport, and every release_lib module
    committed at `commit`; the working tree must hold no extra module."""
    committed = run_git(
        repo, "ls-tree", "-r", "--name-only", commit, "tools/release/release_lib"
    ).splitlines()
    relatives = [
        "tools/release/release.py",
        "tools/release/windows-ssh.py",
        *sorted(name for name in committed if name.endswith(".py")),
    ]
    working = sorted(
        path.relative_to(repo).as_posix()
        for path in (Path(repo) / "tools/release/release_lib").glob("*.py")
    )
    extra = sorted(set(working) - set(relatives))
    if extra:
        raise ReleaseError(
            f"{extra[0]} is not in {commit}; run the release from the requested commit"
        )
    return relatives


def require_committed_tools(repo, commit):
    """The controller and transported worker must be the requested commit's bytes."""
    for relative in _worker_tool_paths(repo, commit):
        expected = _committed_bytes(repo, commit, relative)
        working = Path(repo) / relative
        if not working.is_file() or working.read_bytes() != expected:
            raise ReleaseError(
                f"{relative} differs from {commit}; run the release from the requested commit"
            )


def require_commit(value, label="commit"):
    if not isinstance(value, str) or not FULL_COMMIT.fullmatch(value):
        raise ReleaseError(f"{label} must be a full lowercase 40-character commit id")
    return value


def client_commit_at(repo, commit):
    require_commit(commit)
    line = run_git(repo, "ls-tree", commit, "vendor/fr-client-rust")
    fields = line.split()
    if len(fields) == 4 and fields[0] == "160000" and fields[3] == "vendor/fr-client-rust":
        return require_commit(fields[2], "client gitlink")
    in_repo = run_git(repo, "ls-tree", commit, "crates/client/Cargo.toml")
    if in_repo.strip():
        return commit
    raise ReleaseError(f"{commit} has no vendor/fr-client-rust gitlink or in-repo crates/client")


def version_at(repo, commit):
    cargo = run_git(repo, "show", f"{commit}:Cargo.toml")
    match = re.search(r"(?ms)^\[workspace\.package\]\s+.*?^version\s*=\s*\"([^\"]+)\"", cargo)
    if not match:
        raise ReleaseError("workspace.package.version is missing from Cargo.toml")
    return match.group(1)


def release_name_at(repo, commit):
    source = run_git(repo, "show", f"{commit}:crates/panel/src/build_info.rs")
    match = re.search(r'pub const RELEASE: &str = "([^"]+)";', source)
    if not match:
        raise ReleaseError("panel RELEASE is missing from build_info.rs")
    return match.group(1).title()
