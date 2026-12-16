"""Safe archive members, extraction, export trees, and the two transport
archives (source and local inputs)."""

import io
import os
import shutil
import stat
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath

from release_lib.catalog import validate_verified_catalog
from release_lib.common import ReleaseError, run, sha256_file

__all__ = [
    "safe_tar_members",
    "safe_extract_tar",
    "safe_extract_zip",
    "ensure_tree_is_regular",
    "add_tree_to_tar",
    "create_source_archive",
    "create_inputs_archive",
]


def safe_tar_members(archive):
    with tarfile.open(archive, "r:*") as source:
        members = source.getmembers()
        seen = set()
        for member in members:
            name = PurePosixPath(member.name)
            if (
                not member.name
                or "\\" in member.name
                or name.is_absolute()
                or any(part in ("", ".", "..") for part in name.parts)
            ):
                raise ReleaseError(f"unsafe archive member: {member.name}")
            normalized = name.as_posix()
            if normalized in seen:
                raise ReleaseError(f"duplicate archive member: {member.name}")
            seen.add(normalized)
            if member.issym() or member.islnk() or not (member.isdir() or member.isfile()):
                raise ReleaseError(f"unsupported archive member: {member.name}")
        return members


def safe_extract_tar(archive, destination):
    destination = Path(destination)
    if destination.exists():
        raise ReleaseError(f"extraction destination already exists: {destination}")
    destination.mkdir(parents=True)
    members = safe_tar_members(archive)
    with tarfile.open(archive, "r:*") as source:
        source.extractall(destination, members=members)


def safe_extract_zip(archive, destination):
    destination = Path(destination)
    if destination.exists():
        raise ReleaseError(f"extraction destination already exists: {destination}")
    destination.mkdir(parents=True)
    with zipfile.ZipFile(archive) as source:
        seen = set()
        for info in source.infolist():
            name = PurePosixPath(info.filename)
            mode = info.external_attr >> 16
            if (
                not info.filename
                or "\\" in info.filename
                or name.is_absolute()
                or any(part in ("", ".", "..") for part in name.parts)
                or stat.S_ISLNK(mode)
            ):
                raise ReleaseError(f"unsafe zip member: {info.filename}")
            normalized = name.as_posix()
            if normalized in seen:
                raise ReleaseError(f"duplicate zip member: {info.filename}")
            seen.add(normalized)
        for info in source.infolist():
            target = destination.joinpath(*PurePosixPath(info.filename).parts)
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            with source.open(info) as member, target.open("wb") as output:
                shutil.copyfileobj(member, output)
            mode = (info.external_attr >> 16) & 0o777
            if mode:
                target.chmod(mode)


def ensure_tree_is_regular(root, exclude_git=False):
    root = Path(root)
    for directory, directories, files in os.walk(root):
        if exclude_git:
            directories[:] = [name for name in directories if name != ".git"]
        for name in [*directories, *files]:
            path = Path(directory) / name
            if path.is_symlink() or not (path.is_dir() or path.is_file()):
                raise ReleaseError(f"unsupported file in export: {path}")


def add_tree_to_tar(archive, source, arcname, exclude_git=False):
    source = Path(source)
    ensure_tree_is_regular(source, exclude_git)
    prefix = PurePosixPath(arcname)

    def filter_member(member):
        relative = PurePosixPath(member.name).relative_to(prefix)
        if exclude_git and ".git" in relative.parts:
            return None
        return member

    archive.add(source, arcname=arcname, recursive=True, filter=filter_member)


def _extract_client_submodule(client_repo, client_commit, client_tar, source):
    run(["git", "-C", client_repo, "archive", "--format=tar", "--output", client_tar,
         client_commit])
    client = source / "vendor/fr-client-rust"
    client.parent.mkdir(parents=True, exist_ok=True)
    if client.exists():
        if not client.is_dir() or any(client.iterdir()):
            raise ReleaseError("host export contains files at the client gitlink")
        client.rmdir()
    safe_extract_tar(client_tar, client)


def create_source_archive(repo, client_repo, commit, client_commit, output):
    """Export the exact host and client commits into one source archive."""
    with tempfile.TemporaryDirectory(prefix="274bot-source-export-") as temporary:
        temporary = Path(temporary)
        host_tar = temporary / "host.tar"
        client_tar = temporary / "client.tar"
        run(["git", "-C", repo, "archive", "--format=tar", "--output", host_tar, commit])
        source = temporary / "source"
        safe_extract_tar(host_tar, source)
        if client_commit != commit:
            _extract_client_submodule(client_repo, client_commit, client_tar, source)
        with tarfile.open(output, "w:gz") as archive:
            for child in sorted(source.iterdir(), key=lambda path: path.name):
                add_tree_to_tar(archive, child, child.name)
    return {"sha256": sha256_file(output), "bytes": Path(output).stat().st_size}


def create_inputs_archive(game_data_roots, rs2b0t, snapshot_root, snapshot_version, output,
                          *, verified_catalog=b"", snapshot_377_root=None,
                          snapshot_377_version=None):
    """Transport local generator, navigation, and optional map-bake inputs."""
    validate_verified_catalog(verified_catalog)
    with tarfile.open(output, "w:gz") as archive:
        revisions = _input_revisions(game_data_roots)
        for revision in revisions:
            engine = Path(game_data_roots[f"GAME_DATA_{revision}_ENGINE"])
            content = Path(game_data_roots[f"GAME_DATA_{revision}_CONTENT"])
            add_tree_to_tar(
                archive, engine, f"game-data/{revision}/engine", exclude_git=True
            )
            add_tree_to_tar(
                archive, content, f"game-data/{revision}/content", exclude_git=True
            )
        add_tree_to_tar(archive, rs2b0t, "rs2b0t", exclude_git=True)
        verified_info = tarfile.TarInfo("verified-catalog.txt")
        verified_info.size = len(verified_catalog)
        verified_info.mode = 0o644
        archive.addfile(verified_info, io.BytesIO(verified_catalog))
        _add_snapshot_tree(archive, snapshot_root, snapshot_version, "snapshots",
                           "--snapshot-root", "--snapshot-version")
        _add_snapshot_tree(archive, snapshot_377_root, snapshot_377_version, "snapshots-377",
                           "--snapshot-377-root", "--snapshot-377-version")


def _input_revisions(game_data_roots):
    revisions = ["274", "289"]
    has_377_engine = bool(game_data_roots.get("GAME_DATA_377_ENGINE"))
    has_377_content = bool(game_data_roots.get("GAME_DATA_377_CONTENT"))
    if has_377_engine != has_377_content:
        raise ReleaseError(
            "GAME_DATA_377_ENGINE and GAME_DATA_377_CONTENT must be provided together"
        )
    if has_377_engine:
        revisions.append("377")
    return revisions


def _add_snapshot_tree(archive, snapshot_root, snapshot_version, directory,
                       root_flag, version_flag):
    if snapshot_root is not None:
        if not snapshot_version:
            raise ReleaseError(f"{version_flag} is required with {root_flag}")
        snapshot = Path(snapshot_root) / snapshot_version
        add_tree_to_tar(
            archive, snapshot, f"{directory}/{snapshot_version}", exclude_git=True
        )
    elif snapshot_version:
        raise ReleaseError(f"{root_flag} is required with {version_flag}")
