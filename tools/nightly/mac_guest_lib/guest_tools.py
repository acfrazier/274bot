"""Guest toolchain installs: download, Node archive extraction, Python, Node, Rust.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import os
import platform
import re
import shutil
import stat
import sys
import tarfile
import urllib.request
from pathlib import Path, PurePosixPath
from typing import Tuple

import nightly_mac_guest

def download(url: str, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    request = urllib.request.Request(url, headers={"User-Agent": "274bot-nightly"})
    with urllib.request.urlopen(request, timeout=60) as response, destination.open("wb") as output:
        shutil.copyfileobj(response, output, length=1024 * 1024)



def safe_extract_node(archive: Path, destination: Path) -> None:
    destination.mkdir(parents=True, exist_ok=True)
    root = destination.resolve()
    with tarfile.open(str(archive), mode="r:gz") as bundle:
        for member in bundle:
            _check_node_member(member, destination, root)
            _extract_node_member(bundle, member, destination, root)


def _check_node_member(member: tarfile.TarInfo, destination: Path, root: Path) -> None:
    relative = PurePosixPath(member.name)
    if relative.is_absolute() or not relative.parts or ".." in relative.parts:
        raise nightly_mac_guest.NightlyError(f"unsafe Node archive member: {member.name!r}")
    target = destination.joinpath(*relative.parts)
    if not nightly_mac_guest.is_within(target.resolve(strict=False), root):
        raise nightly_mac_guest.NightlyError(f"Node archive member escapes tool directory: {member.name!r}")


def _extract_node_member(bundle: tarfile.TarFile, member: tarfile.TarInfo,
                         destination: Path, root: Path) -> None:
    target = destination.joinpath(*PurePosixPath(member.name).parts)
    if member.isdir():
        target.mkdir(parents=True, exist_ok=True)
        os.chmod(str(target), member.mode & 0o777)
    elif member.isfile():
        _extract_node_file(bundle, member, target)
    elif member.issym() or member.islnk():
        _extract_node_link(member, target, destination, root)
    else:
        raise nightly_mac_guest.NightlyError(f"unsupported Node archive member: {member.name!r}")


def _extract_node_file(bundle: tarfile.TarFile, member: tarfile.TarInfo, target: Path) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    source = bundle.extractfile(member)
    if source is None:
        raise nightly_mac_guest.NightlyError(f"Node archive member has no data: {member.name}")
    with source, target.open("wb") as output:
        shutil.copyfileobj(source, output, length=1024 * 1024)
    os.chmod(str(target), member.mode & 0o777)


def _extract_node_link(member: tarfile.TarInfo, target: Path, destination: Path,
                       root: Path) -> None:
    link = PurePosixPath(member.linkname)
    if link.is_absolute():
        raise nightly_mac_guest.NightlyError(f"absolute link in Node archive: {member.name!r}")
    link_target = target.parent.joinpath(*link.parts)
    if not nightly_mac_guest.is_within(link_target.resolve(strict=False), root):
        raise nightly_mac_guest.NightlyError(f"Node archive link escapes tool directory: {member.name!r}")
    target.parent.mkdir(parents=True, exist_ok=True)
    if member.issym():
        os.symlink(member.linkname, str(target))
    else:
        hard_target = destination.joinpath(*link.parts)
        os.link(str(hard_target), str(target))



def install_python(tools_root: Path, home: Path) -> Path:
    if sys.version_info >= (3, 10):
        return Path(sys.executable)
    bin_dir = tools_root / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    uv = bin_dir / "uv"
    if not uv.is_file():
        install_script = tools_root / "uv-install.sh"
        nightly_mac_guest.download("https://astral.sh/uv/install.sh", install_script)
        env = os.environ.copy()
        env.update({
            "HOME": str(home),
            "UV_INSTALL_DIR": str(bin_dir),
            "UV_NO_MODIFY_PATH": "1",
            "UV_PYTHON_INSTALL_DIR": str(tools_root / "python"),
            "UV_CACHE_DIR": str(tools_root / "uv-cache"),
        })
        nightly_mac_guest.run_command(["/bin/sh", str(install_script)], env=env)
    env = os.environ.copy()
    env.update({
        "HOME": str(home),
        "UV_PYTHON_INSTALL_DIR": str(tools_root / "python"),
        "UV_CACHE_DIR": str(tools_root / "uv-cache"),
    })
    nightly_mac_guest.run_command([str(uv), "python", "install", nightly_mac_guest.PYTHON_VERSION], env=env)
    result = nightly_mac_guest.run_command([str(uv), "python", "find", nightly_mac_guest.PYTHON_VERSION], env=env)
    python_path = Path(result.stdout.strip().splitlines()[-1])
    if not python_path.is_file():
        raise nightly_mac_guest.NightlyError(f"uv did not install Python {nightly_mac_guest.PYTHON_VERSION}: {python_path}")
    return python_path



def install_node(tools_root: Path, home: Path) -> Tuple[Path, str]:
    if platform.machine().lower() not in ("arm64", "aarch64"):
        raise nightly_mac_guest.NightlyError(f"Tart guest architecture is not Apple Silicon: {platform.machine()}")
    version = nightly_mac_guest.NODE_VERSION
    filename = f"node-v{version}-darwin-arm64.tar.gz"
    base_url = f"https://nodejs.org/dist/v{version}"
    checksums = tools_root / "node-SHASUMS256.txt"
    archive = tools_root / filename
    nightly_mac_guest.download(base_url + "/SHASUMS256.txt", checksums)
    expected = _find_node_checksum(checksums, filename, version)
    nightly_mac_guest.download(base_url + "/" + filename, archive)
    if nightly_mac_guest.sha256_file(archive) != expected:
        raise nightly_mac_guest.NightlyError(f"Node {version} archive checksum mismatch")
    node_root = _extract_node_tree(tools_root, archive, version)
    node = node_root / "bin/node"
    npm = node_root / "bin/npm"
    if not node.is_file() or not npm.exists():
        raise nightly_mac_guest.NightlyError(f"Node {version} archive has no node/npm binaries")
    os.chmod(str(node), os.stat(str(node)).st_mode | stat.S_IXUSR)
    os.chmod(str(npm), os.stat(str(npm)).st_mode | stat.S_IXUSR)
    final_root = tools_root / f"node-v{version}-darwin-arm64"
    shutil.rmtree(str(final_root), ignore_errors=True)
    node_root.rename(final_root)
    shutil.rmtree(str(tools_root / "node-extract"))
    archive.unlink(missing_ok=True)
    checksums.unlink(missing_ok=True)
    return final_root / "bin", version


def _find_node_checksum(checksums: Path, filename: str, version: str) -> str:
    expected = None
    for line in checksums.read_text(encoding="utf-8").splitlines():
        fields = line.split()
        if len(fields) == 2 and fields[1] == filename:
            expected = fields[0]
            break
    if not expected or not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise nightly_mac_guest.NightlyError(f"Node {version} checksums do not list {filename}")
    return expected


def _extract_node_tree(tools_root: Path, archive: Path, version: str) -> Path:
    extract_root = tools_root / "node-extract"
    if extract_root.exists():
        shutil.rmtree(str(extract_root))
    nightly_mac_guest.safe_extract_node(archive, extract_root)
    return extract_root / f"node-v{version}-darwin-arm64"



def install_rust(guest_home: Path, home: Path) -> Tuple[Path, Path]:
    cargo_home = guest_home / ".cargo"
    rustup_home = guest_home / ".rustup"
    cargo_home.mkdir(parents=True, exist_ok=True)
    rustup_home.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update({
        "HOME": str(home),
        "CARGO_HOME": str(cargo_home),
        "RUSTUP_HOME": str(rustup_home),
        "RUSTUP_INIT_SKIP_PATH_CHECK": "yes",
    })
    rustup = cargo_home / "bin/rustup"
    if not rustup.exists():
        init_path = guest_home / "rustup-init"
        nightly_mac_guest.download("https://static.rust-lang.org/rustup/dist/aarch64-apple-darwin/rustup-init", init_path)
        os.chmod(str(init_path), 0o755)
        nightly_mac_guest.run_command([
            str(init_path), "-y", "--no-modify-path", "--profile", "minimal",
            "--default-toolchain", "none",
        ], env=env)
        init_path.unlink(missing_ok=True)
    nightly_mac_guest.run_command([
        str(rustup), "toolchain", "install", nightly_mac_guest.RUST_VERSION, "--profile", "minimal",
        "--component", "clippy", "--component", "rustfmt",
    ], env=env)
    return cargo_home, rustup_home
