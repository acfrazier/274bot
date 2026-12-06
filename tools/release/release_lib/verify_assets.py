"""Artifact-side verification: candidate discovery, SHA256SUMS checking,
and the dry-run verify plan."""

import re
from pathlib import Path

from release_lib.common import ReleaseError, sha256_file
from release_lib.constants import ARCHIVE_SUFFIX, ARCH_NAME, PLATFORMS
from release_lib.payload import selected_platforms

__all__ = [
    "discover_candidate_archives",
    "verify_sha256s",
    "render_verify_plan",
]


def discover_candidate_archives(artifact_dir):
    artifact_dir = Path(artifact_dir)
    candidates = {}
    for platform in PLATFORMS:
        matches = sorted(
            artifact_dir.glob(
                f"274bot-*-{ARCH_NAME[platform]}{ARCHIVE_SUFFIX[platform]}"
            )
        )
        if len(matches) > 1:
            raise ReleaseError(
                f"expected at most one {platform} archive in {artifact_dir}, found {matches}"
            )
        if matches:
            candidates[platform] = matches[0]
    recognized = {path.name for path in candidates.values()}
    actual = {
        path.name for path in artifact_dir.glob("274bot-*")
        if path.is_file() and (
            path.name.endswith(".zip") or path.name.endswith(".tar.gz")
        )
    }
    if actual != recognized:
        raise ReleaseError(
            "unexpected release archives beside candidate: "
            + ", ".join(sorted(actual - recognized))
        )
    return candidates


def verify_sha256s(artifact_dir, archives):
    checksum_path = Path(artifact_dir) / "SHA256SUMS"
    if not checksum_path.is_file():
        raise ReleaseError(f"missing SHA256SUMS: {checksum_path}")
    rows = {}
    for line in checksum_path.read_text().splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([^\r\n]+)", line)
        if not match or match.group(2) in rows:
            raise ReleaseError("malformed or duplicate SHA256SUMS row")
        rows[match.group(2)] = match.group(1)
    expected = {path.name for path in archives.values()}
    if set(rows) != expected:
        raise ReleaseError(
            f"SHA256SUMS membership differs from candidate: {sorted(set(rows) ^ expected)}"
        )
    for path in archives.values():
        if sha256_file(path) != rows[path.name]:
            raise ReleaseError(f"SHA256SUMS mismatch: {path.name}")


def render_verify_plan(args):
    return {
        "mode": "dry-run",
        "action": "verify",
        "host_commit": args.commit,
        "platforms": [
            {
                "platform": platform,
                "steps": [
                    "extract into a fresh directory with traversal/link rejection",
                    "verify exact membership, byte counts, and SHA-256 release manifest",
                    "run panel-play --help and tui-play --help on the native platform",
                    "require a clean host checkout at the requested commit before the map check",
                    "build each shipped revision's map catalogue from the packaged data and run its searches",
                ] + ([
                    "on macOS, verify all signatures, the staple, and Gatekeeper acceptance",
                ] if platform == "macos" else []),
            }
            for platform in selected_platforms(args.platform)
        ],
        "not_performed": ["tag", "push", "publish"],
    }
