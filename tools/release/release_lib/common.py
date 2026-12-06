"""The release error type, file hashing, JSON writing, and command running."""

import hashlib
import json
import shlex
import subprocess
from pathlib import Path

__all__ = ["ReleaseError", "sha256_file", "write_json", "run"]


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
