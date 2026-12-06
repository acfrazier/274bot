"""The release error type, file hashing, JSON writing, and command running."""

import hashlib
import json
import shlex
import subprocess
import tarfile
from pathlib import Path

__all__ = [
    "ReleaseError",
    "sha256_file",
    "write_json",
    "run",
    "worker_sources",
    "write_worker_archive",
]


class ReleaseError(RuntimeError):
    pass


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_json(path, value):
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def run(command, *, cwd=None, env=None, capture=False, timeout=None):
    result = subprocess.run(
        [str(part) for part in command],
        cwd=cwd,
        env=env,
        text=True,
        capture_output=capture,
        timeout=timeout,
        check=False,
    )
    if result.returncode:
        detail = (result.stderr or result.stdout or "").strip() if capture else ""
        raise ReleaseError("command failed ({}): {}{}".format(
            result.returncode,
            shlex.join(str(part) for part in command),
            "\n" + detail if detail else "",
        ))
    return result.stdout.strip() if capture else ""


def worker_sources(tools_dir):
    """The remote worker's code as (path, archive name) pairs: the release.py
    facade plus every release_lib module it imports."""
    tools = Path(tools_dir)
    sources = [(tools / "release.py", "release.py")]
    for path in sorted((tools / "release_lib").glob("*.py")):
        sources.append((path, f"release_lib/{path.name}"))
    return sources


def write_worker_archive(destination, tools_dir, extra=()):
    """Write a tar.gz holding the worker code, plus any extra (path, name) pairs."""
    with tarfile.open(destination, "w:gz") as archive:
        for path, arcname in [*extra, *worker_sources(tools_dir)]:
            archive.add(path, arcname=arcname)
