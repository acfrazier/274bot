"""Run-folder checksums, safe archive extraction, and result publication.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import hashlib
import os
import re
import shutil
import stat
import tarfile
import tempfile
from pathlib import Path, PurePosixPath
from typing import Callable, Dict, List, Sequence

import nightly_mac_guest

def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()



def write_sha256sums(root: Path) -> None:
    rows: List[str] = []
    files = sorted(
        (path for path in root.rglob("*") if path.is_file() and not path.is_symlink()
         and path not in (root / "SHA256SUMS", root / "DONE")),
        key=lambda path: path.relative_to(root).as_posix(),
    )
    for path in files:
        relative = path.relative_to(root).as_posix()
        if "\n" in relative or "\r" in relative:
            raise nightly_mac_guest.NightlyError(f"run file name cannot be represented in SHA256SUMS: {relative!r}")
        rows.append(f"{nightly_mac_guest.sha256_file(path)}  {relative}")
    (root / "SHA256SUMS").write_text("\n".join(rows) + "\n", encoding="utf-8")



def verify_sha256sums(root: Path) -> None:
    manifest = root / "SHA256SUMS"
    if not manifest.is_file() or manifest.is_symlink():
        raise nightly_mac_guest.NightlyError(f"run folder has no regular SHA256SUMS: {root.name}")
    expected = _parse_sha_manifest(root, manifest)
    actual = _scan_run_files(root, manifest)
    if set(expected) != set(actual):
        missing = sorted(set(actual) - set(expected))
        extra = sorted(set(expected) - set(actual))
        raise nightly_mac_guest.NightlyError(f"SHA256SUMS coverage mismatch in {root.name}: unlisted={missing[:3]} absent={extra[:3]}")
    _verify_digests(root, expected, actual)


def _parse_sha_manifest(root: Path, manifest: Path) -> Dict[str, str]:
    expected: Dict[str, str] = {}
    for line_number, line in enumerate(manifest.read_text(encoding="utf-8").splitlines(), 1):
        match = re.fullmatch(r"([0-9a-f]{64})  (.+)", line)
        if not match:
            raise nightly_mac_guest.NightlyError(f"invalid SHA256SUMS line {line_number} in {root.name}")
        relative = PurePosixPath(match.group(2))
        if relative.is_absolute() or not relative.parts or ".." in relative.parts:
            raise nightly_mac_guest.NightlyError(f"unsafe SHA256SUMS path in {root.name}: {relative}")
        key = relative.as_posix()
        if key == "SHA256SUMS" or key in expected:
            raise nightly_mac_guest.NightlyError(f"duplicate or recursive SHA256SUMS entry in {root.name}: {key}")
        expected[key] = match.group(1)
    return expected


def _scan_run_files(root: Path, manifest: Path) -> Dict[str, Path]:
    actual: Dict[str, Path] = {}
    for path in root.rglob("*"):
        if path.is_symlink():
            continue
        if path.is_file():
            if path not in (manifest, root / "DONE"):
                actual[path.relative_to(root).as_posix()] = path
        elif not path.is_dir():
            raise nightly_mac_guest.NightlyError(f"unsupported run output type: {path}")
    return actual


def _verify_digests(root: Path, expected: Dict[str, str], actual: Dict[str, Path]) -> None:
    for relative, expected_digest in expected.items():
        actual_digest = nightly_mac_guest.sha256_file(actual[relative])
        if actual_digest != expected_digest:
            raise nightly_mac_guest.NightlyError(f"SHA256SUMS mismatch in {root.name}: {relative}")



def safe_extract_archive(archive: Path, destination: Path, *, allow_links: bool) -> List[tarfile.TarInfo]:
    destination.mkdir(parents=True, exist_ok=True)
    root_real = destination.resolve()
    with tarfile.open(str(archive), mode="r:") as bundle:
        members = bundle.getmembers()
        for member in members:
            _check_member_path(member, destination, root_real)
            target = destination.joinpath(*PurePosixPath(member.name).parts)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            if member.isfile():
                _extract_member_file(bundle, member, target)
                continue
            if allow_links and (member.issym() or member.islnk()):
                _extract_member_link(member, target, destination, root_real)
                continue
            raise nightly_mac_guest.NightlyError(f"unsupported archive member type: {member.name!r}")
    return members


def _check_member_path(member: tarfile.TarInfo, destination: Path, root_real: Path) -> None:
    relative = PurePosixPath(member.name)
    if relative.is_absolute() or not relative.parts or ".." in relative.parts:
        raise nightly_mac_guest.NightlyError(f"unsafe archive member: {member.name!r}")
    target = destination.joinpath(*relative.parts)
    if not nightly_mac_guest.is_within(target.resolve(strict=False), root_real):
        raise nightly_mac_guest.NightlyError(f"archive member escapes destination: {member.name!r}")


def _extract_member_file(bundle: tarfile.TarFile, member: tarfile.TarInfo, target: Path) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    source = bundle.extractfile(member)
    if source is None:
        raise nightly_mac_guest.NightlyError(f"archive member has no data: {member.name}")
    with source, target.open("wb") as output:
        shutil.copyfileobj(source, output, length=1024 * 1024)
    os.chmod(str(target), member.mode & 0o777)


def _extract_member_link(member: tarfile.TarInfo, target: Path, destination: Path,
                         root_real: Path) -> None:
    link = PurePosixPath(member.linkname)
    if link.is_absolute() or ".." in link.parts:
        raise nightly_mac_guest.NightlyError(f"unsafe archive link: {member.name!r} -> {member.linkname!r}")
    target.parent.mkdir(parents=True, exist_ok=True)
    link_target = target.parent.joinpath(*link.parts)
    if not nightly_mac_guest.is_within(link_target.resolve(strict=False), root_real):
        raise nightly_mac_guest.NightlyError(f"archive link escapes destination: {member.name!r}")
    if member.issym():
        os.symlink(member.linkname, str(target))
    else:
        os.link(str(destination.joinpath(*link.parts)), str(target))



def validate_archive_members(members: Sequence[tarfile.TarInfo], archive_name: str) -> int:
    roots = set()
    total = 0
    for member in members:
        relative = PurePosixPath(member.name)
        if relative.is_absolute() or not relative.parts or ".." in relative.parts:
            raise nightly_mac_guest.NightlyError(f"unsafe archive member in {archive_name}: {member.name!r}")
        roots.add(relative.parts[0])
        if member.isfile():
            if member.size < 0:
                raise nightly_mac_guest.NightlyError(f"negative archive size in {archive_name}: {member.name}")
            total += member.size
        elif not member.isdir():
            raise nightly_mac_guest.NightlyError(f"unsupported result archive entry in {archive_name}: {member.name}")
    if len(roots) != 1:
        raise nightly_mac_guest.NightlyError(f"result archive must contain one run folder: {archive_name}")
    root = next(iter(roots))
    if root != Path(archive_name).stem:
        raise nightly_mac_guest.NightlyError(f"archive root does not match its name: {archive_name}")
    return total



def unique_run_destination(runs_root: Path, source_name: str) -> Path:
    first = runs_root / source_name
    if not first.exists() and not first.is_symlink():
        return first
    match = re.fullmatch(r"(.+)-r([2-9][0-9]*)", source_name)
    if match:
        base, start = match.group(1), int(match.group(2)) + 1
    else:
        base, start = source_name, 2
    attempt = start
    while True:
        candidate = runs_root / f"{base}-r{attempt}"
        if not candidate.exists() and not candidate.is_symlink():
            return candidate
        attempt += 1



def publish_archives(outbox: Path, runs_root: Path, disk_check: Callable[[], int],
                     min_free_bytes: int) -> List[Path]:
    published: List[Path] = []
    if not outbox.is_dir():
        return published
    runs_root.mkdir(parents=True, exist_ok=True)
    if runs_root.is_symlink():
        raise nightly_mac_guest.NightlyError(f"NIGHTLY result root must not be a symlink: {runs_root}")
    archives = sorted(
        (path for path in outbox.iterdir() if path.suffix == ".tar" and path.is_file()
         and not path.is_symlink()),
        key=lambda path: path.name,
    )
    for archive in archives:
        _publish_one_archive(archive, runs_root, disk_check, min_free_bytes, published)
        if disk_check() <= min_free_bytes:
            raise nightly_mac_guest.DiskFloorError(
                f"scratch reached the {min_free_bytes / nightly_mac_guest.GIB:.0f} GiB floor while publishing results"
            )
    return published


def _publish_one_archive(archive: Path, runs_root: Path, disk_check: Callable[[], int],
                         min_free_bytes: int, published: List[Path]) -> None:
    members: List[tarfile.TarInfo]
    with tarfile.open(str(archive), mode="r:") as bundle:
        members = bundle.getmembers()
    total_bytes = nightly_mac_guest.validate_archive_members(members, archive.name)
    free = disk_check()
    if free - total_bytes <= min_free_bytes:
        raise nightly_mac_guest.DiskFloorError(
            f"copying {archive.name} needs {total_bytes / nightly_mac_guest.GIB:.1f} GiB, "
            f"but scratch must retain {min_free_bytes / nightly_mac_guest.GIB:.0f} GiB free"
        )
    temporary = Path(tempfile.mkdtemp(prefix=".incoming-nightly-", dir=str(runs_root)))
    try:
        nightly_mac_guest.safe_extract_archive(archive, temporary, allow_links=False)
        destination = _stage_and_verify_run(archive, temporary, runs_root)
        published.append(destination)
        nightly_mac_guest.log(f"published {destination.name} ({total_bytes / nightly_mac_guest.GIB:.2f} GiB)")
    finally:
        shutil.rmtree(str(temporary), ignore_errors=True)


def _stage_and_verify_run(archive: Path, temporary: Path, runs_root: Path) -> Path:
    source_name = Path(archive.name).stem
    staged = temporary / source_name
    if not staged.is_dir() or staged.is_symlink():
        raise nightly_mac_guest.NightlyError(f"result archive has no run directory: {archive.name}")
    if not (staged / "SHA256SUMS").is_file():
        nightly_mac_guest.write_sha256sums(staged)
    nightly_mac_guest.verify_sha256sums(staged)
    destination = nightly_mac_guest.unique_run_destination(runs_root, source_name)
    os.replace(str(staged), str(destination))
    return destination



def add_archive_tree(bundle: tarfile.TarFile, root: Path) -> None:
    root_info = os.lstat(str(root))
    if not stat.S_ISDIR(root_info.st_mode) or stat.S_ISLNK(root_info.st_mode):
        raise nightly_mac_guest.NightlyError(f"run output is not a real directory: {root}")
    root_member = tarfile.TarInfo(root.name)
    root_member.type = tarfile.DIRTYPE
    root_member.mode = stat.S_IMODE(root_info.st_mode)
    root_member.mtime = int(root_info.st_mtime)
    bundle.addfile(root_member)
    for directory, names, files in os.walk(str(root), topdown=True, followlinks=False):
        base = Path(directory)
        _add_archive_dirs(bundle, root, base, names)
        _add_archive_files(bundle, root, base, files)


def _add_archive_dirs(bundle: tarfile.TarFile, root: Path, base: Path, names: list) -> None:
    names[:] = sorted(name for name in names if not (base / name).is_symlink())
    for name in names:
        path = base / name
        info = os.lstat(str(path))
        relative = path.relative_to(root).as_posix()
        member = tarfile.TarInfo(f"{root.name}/{relative}")
        member.type = tarfile.DIRTYPE
        member.mode = stat.S_IMODE(info.st_mode)
        member.mtime = int(info.st_mtime)
        bundle.addfile(member)


def _add_archive_files(bundle: tarfile.TarFile, root: Path, base: Path, files: list) -> None:
    for name in sorted(files):
        path = base / name
        info = os.lstat(str(path))
        if stat.S_ISLNK(info.st_mode):
            continue
        if not stat.S_ISREG(info.st_mode):
            raise nightly_mac_guest.NightlyError(f"unsupported run output type: {path}")
        relative = path.relative_to(root).as_posix()
        member = tarfile.TarInfo(f"{root.name}/{relative}")
        member.size = info.st_size
        member.mode = stat.S_IMODE(info.st_mode)
        member.mtime = int(info.st_mtime)
        with path.open("rb") as source:
            bundle.addfile(member, source)



def export_run_archives(runs_root: Path, outbox: Path) -> List[Path]:
    """Copy real run files to per-session archives on the host virtiofs share."""
    outbox.mkdir(parents=True, exist_ok=True)
    exported: List[Path] = []
    for run_dir in sorted(runs_root.iterdir(), key=lambda path: path.name):
        if run_dir.is_symlink() or not run_dir.is_dir():
            continue
        # Host run-name reservations are empty directories until the guest
        # creates the corresponding GUI run.
        if not any(run_dir.iterdir()):
            continue
        if not (run_dir / "SHA256SUMS").is_file():
            nightly_mac_guest.write_sha256sums(run_dir)
        archive = outbox / f"{run_dir.name}.tar"
        if archive.exists():
            continue
        temporary = archive.with_name(archive.name + ".tmp")
        temporary.unlink(missing_ok=True)
        with tarfile.open(str(temporary), mode="w:") as bundle:
            nightly_mac_guest.add_archive_tree(bundle, run_dir)
        temporary.replace(archive)
        exported.append(archive)
        print(f"exported {run_dir.name}", flush=True)
    return exported
