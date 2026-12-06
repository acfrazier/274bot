"""Verifying a shipped package archive: extraction, manifest membership,
per-file digests, and the staged map revisions a package declares."""

import json
import subprocess
from pathlib import Path

from release_lib.archives import safe_extract_tar, safe_extract_zip
from release_lib.common import ReleaseError
from release_lib.payload import verify_file_record

__all__ = [
    "extracted_base",
    "verify_package_archive",
    "staged_map_revisions",
]


def extracted_base(destination):
    entries = list(Path(destination).iterdir())
    if len(entries) != 1 or not entries[0].is_dir():
        raise ReleaseError(
            f"archive must contain exactly one package directory: {entries}"
        )
    return entries[0]


def _run_help(base, manifest):
    help_results = {}
    if not manifest.get("run_help"):
        return help_results
    suffix = ".exe" if manifest["platform"] == "windows" else ""
    for name in ("panel-play", "tui-play"):
        result = subprocess.run(
            [str(base / (name + suffix)), "--help"],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        first = (result.stdout or result.stderr).strip().splitlines()
        help_results[name] = {
            "exit": result.returncode,
            "first_line": first[0][:160] if first else "",
        }
        if name == "panel-play" and result.returncode != 0:
            raise ReleaseError(f"{name} --help failed with {result.returncode}")
        if name == "tui-play" and result.returncode not in (0, 2):
            raise ReleaseError(f"{name} --help failed with {result.returncode}")
    return help_results


def verify_package_archive(archive, destination, *, expected_platform=None,
                           expected_commit=None, run_help=False):
    archive = Path(archive)
    destination = Path(destination)
    if archive.name.endswith(".zip"):
        safe_extract_zip(archive, destination)
    elif archive.name.endswith(".tar.gz"):
        safe_extract_tar(archive, destination)
    else:
        raise ReleaseError(f"unsupported release archive: {archive}")
    base = extracted_base(destination)
    manifest_path = base / "release-manifest.json"
    if not manifest_path.is_file():
        raise ReleaseError("release archive has no release-manifest.json")
    manifest = json.loads(manifest_path.read_text())
    if expected_platform and manifest.get("platform") != expected_platform:
        raise ReleaseError("archive platform does not match requested platform")
    if expected_commit and manifest.get("host_commit") != expected_commit:
        raise ReleaseError("archive host commit does not match requested commit")
    files = manifest.get("files")
    if not isinstance(files, dict):
        raise ReleaseError("release manifest has no files object")
    listed = set(files) | {"release-manifest.json"}
    actual = {path.relative_to(base).as_posix() for path in base.rglob("*") if path.is_file()}
    if actual != listed:
        raise ReleaseError(f"archive membership differs from manifest: {sorted(actual ^ listed)[:5]}")
    for name, record in files.items():
        path = base / name
        verify_file_record(path, record, name)
    manifest["run_help"] = run_help
    help_results = _run_help(base, manifest)
    return base, manifest, help_results


def staged_map_revisions(base, primary, manifest=None):
    """Map bundles a staged package ships: 289 is required; other revisions when present or declared."""
    shipped = {int(path.name) for path in (Path(base) / "map").glob("*") if path.name.isdigit()}
    if primary == 289:
        shipped.add(289)
    elif manifest and manifest.get("map_catalogue"):
        shipped.add(primary)
    if manifest:
        for rev in (manifest.get("extra_map_bundles") or {}):
            if str(rev).isdigit():
                shipped.add(int(rev))
    return sorted(shipped)
