"""Changed-path listing for `--diff BASE..HEAD`."""
from __future__ import annotations

from pathlib import Path
import subprocess

from live_map_lib.constants import ROOT
from live_map_lib.model import MapError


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
    return list(dict.fromkeys(result.stdout.splitlines()))
