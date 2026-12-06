"""Finalization: runtime requirements, the release manifest, archives,
SHA256SUMS, the credits footer, and the dry-run finalize plan."""

import json
import shutil
from pathlib import Path

from release_lib.common import ReleaseError, run, sha256_file, write_json
from release_lib.constants import (
    ARCHIVE_SUFFIX,
    NOTES_FOOTER,
    PLATFORMS,
)
from release_lib.macos_env import MACOS_DEPLOYMENT_TARGET
from release_lib.payload import release_base, selected_platforms

__all__ = [
    "runtime_requirements",
    "package_files",
    "finalize_manifest",
    "create_archive",
    "render_finalize_plan",
    "expected_archive_names",
    "update_sha256s",
    "compose_release_notes",
]


def runtime_requirements(platform):
    if platform == "macos":
        return [f"macOS {MACOS_DEPLOYMENT_TARGET} or later; Apple Silicon"]
    if platform == "linux":
        return [
            "glibc >= 2.39",
            "libssl.so.3, libcrypto.so.3, and libasound.so.2",
            "panel-play: a Wayland or X11 session and a Vulkan 1 loader/driver",
        ]
    return ["Microsoft Visual C++ x64 runtime: VCRUNTIME140.dll and VCRUNTIME140_1.dll"]


def package_files(base, manifest_path):
    files = []
    for path in sorted(Path(base).rglob("*")):
        if path.is_symlink():
            raise ReleaseError(f"package contains a symlink: {path}")
        relative = path.relative_to(base)
        if any(part == ".DS_Store" or part.startswith("._") for part in relative.parts):
            raise ReleaseError(f"package contains forbidden metadata: {relative}")
        if path.is_file() and path != manifest_path:
            files.append(path)
    return files


def finalize_manifest(base, platform, tag, notes, notarization_id=None):
    base = Path(base)
    manifest_path = base / "release-manifest.json"
    if not manifest_path.is_file():
        raise ReleaseError(f"missing release manifest: {manifest_path}")
    manifest = json.loads(manifest_path.read_text())
    if manifest.get("platform") != platform:
        raise ReleaseError("package platform does not match finalize platform")
    shutil.copy2(notes, base / "RELEASE-NOTES.md")
    manifest["tag"] = tag
    manifest["runtime_requirements"] = runtime_requirements(platform)
    if platform == "macos":
        if not notarization_id:
            raise ReleaseError("macOS finalization requires an accepted notarization id")
        manifest.update(
            notarized=True,
            status="notarized",
            notarization_id=notarization_id,
        )
    else:
        manifest.update(notarized=False, status="packaged")
        manifest.pop("notarization_id", None)
    manifest["files"] = {
        path.relative_to(base).as_posix(): {
            "sha256": sha256_file(path),
            "bytes": path.stat().st_size,
        }
        for path in package_files(base, manifest_path)
    }
    write_json(manifest_path, manifest)
    return manifest


def create_archive(base, platform, destination):
    base = Path(base)
    destination = Path(destination)
    if destination.exists():
        raise ReleaseError(f"archive already exists: {destination}")
    if platform == "macos":
        run(["ditto", "-c", "-k", "--norsrc", "--keepParent", base, destination])
    elif platform == "linux":
        made = shutil.make_archive(str(destination)[:-7], "gztar", root_dir=base.parent,
                                   base_dir=base.name)
        if Path(made) != destination:
            raise ReleaseError(f"archive path mismatch: {made}")
    else:
        made = shutil.make_archive(str(destination)[:-4], "zip", root_dir=base.parent,
                                   base_dir=base.name)
        if Path(made) != destination:
            raise ReleaseError(f"archive path mismatch: {made}")
    return destination


def render_finalize_plan(args):
    plans = []
    for platform in selected_platforms(args.platform):
        steps = [
            "copy RELEASE-NOTES.md (with the credits footer) into the staged package",
            "record runtime requirements and re-hash every package file",
            "create the final archive",
            "copy the archive to the local artifact directory",
            "regenerate SHA256SUMS from local archives",
        ]
        if platform == "macos":
            steps[0:0] = [
                f"submit the signed zip with notary profile {args.notary_profile}",
                "require status Accepted, staple and validate 274bot.app",
            ]
        plans.append({"platform": platform, "steps": steps})
    return {
        "mode": "dry-run",
        "action": "finalize",
        "host_commit": args.commit,
        "tag": args.tag or "${TAG}",
        "platforms": plans,
        "not_performed": ["notarize", "tag", "push", "publish"],
    }


def expected_archive_names(tag):
    return {
        release_base(tag, platform) + ARCHIVE_SUFFIX[platform]
        for platform in PLATFORMS
    }


def update_sha256s(artifact_dir, tag):
    artifact_dir = Path(artifact_dir)
    expected = expected_archive_names(tag)
    actual = {
        path.name for path in artifact_dir.glob("274bot-*")
        if path.is_file() and (
            path.name.endswith(".zip") or path.name.endswith(".tar.gz")
        )
    }
    unexpected = actual - expected
    if unexpected:
        raise ReleaseError(
            "unexpected release archives beside candidate: "
            + ", ".join(sorted(unexpected))
        )
    archives = [artifact_dir / name for name in sorted(actual)]
    if not archives:
        raise ReleaseError(f"no release archives in {artifact_dir}")
    text = "".join(f"{sha256_file(path)}  {path.name}\n" for path in archives)
    (artifact_dir / "SHA256SUMS").write_text(text)


def compose_release_notes(notes, destination):
    """Write the release notes with the credits footer appended exactly once."""
    body = Path(notes).read_text()
    footer = NOTES_FOOTER.read_text()
    if footer.strip() not in body:
        body = body.rstrip("\n") + "\n\n" + footer
    destination = Path(destination)
    destination.write_text(body)
    return destination
