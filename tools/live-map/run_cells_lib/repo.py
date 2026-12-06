"""Repository state checks and map loading for the runner."""
from __future__ import annotations

import subprocess
from pathlib import Path

import live_map


def repo_head(repo: Path) -> str:
    result = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise live_map.MapError(f"git rev-parse HEAD failed: {result.stderr.strip()}")
    return result.stdout.strip()


def ensure_clean(repo: Path) -> None:
    result = subprocess.run(
        ["git", "-C", str(repo), "status", "--porcelain", "--untracked-files=no"],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise live_map.MapError(f"git status failed: {result.stderr.strip()}")
    if result.stdout.strip():
        raise live_map.MapError(
            f"refusing to run: {repo} has uncommitted tracked changes:\n{result.stdout.strip()}"
        )


def load_map_for_repo(repo: Path) -> dict:
    candidate = repo / "tools" / "live-map" / "map.toml"
    if candidate.is_file():
        return live_map.load_map(candidate)
    return live_map.load_map()


def load_upstream_manifest_for_repo(repo: Path) -> live_map.UpstreamManifest:
    return live_map.load_upstream_manifest(
        repo / "tools" / "live-map" / "upstream-cases.json"
    )