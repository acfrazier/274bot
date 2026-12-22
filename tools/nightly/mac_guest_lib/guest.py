"""Guest-side entry points: input copying, the toolchain bootstrap, and the guest CLI.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import stat
from pathlib import Path
from typing import Dict, Optional, Sequence, Tuple

import nightly_mac_guest

def copy_guest_input(source: Path, destination: Path) -> None:
    if destination.exists() or destination.is_symlink():
        raise nightly_mac_guest.NightlyError(f"guest input already exists: {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(str(source), str(destination), symlinks=True)
    # Staged host inputs stay read-only, but each private guest copy must be writable.
    for base, _directories, files in os.walk(str(destination), followlinks=False):
        directory = Path(base)
        directory.chmod(stat.S_IMODE(directory.stat().st_mode) | stat.S_IWUSR)
        for name in files:
            path = directory / name
            if not path.is_symlink():
                path.chmod(stat.S_IMODE(path.stat().st_mode) | stat.S_IWUSR)



def guest_bootstrap(input_root: Path, guest_root: Path, guest_home: Path) -> Dict[str, str]:
    """Install pinned guest tools and prepare the selected engine trees."""
    input_root = input_root.resolve(strict=True)
    home, tools_root, temp_root, isohome = _prepare_guest_home(input_root, guest_root, guest_home)
    _copy_engine_inputs(input_root, guest_root)
    python_path = nightly_mac_guest.install_python(tools_root, home)
    node_bin, node_version = nightly_mac_guest.install_node(tools_root, home)
    cargo_home, rustup_home = nightly_mac_guest.install_rust(guest_home, home)
    env = _build_guest_env(home, temp_root, node_bin, cargo_home, rustup_home, tools_root)
    nightly_mac_guest.run_command(["lsof", "-v"], env=env)
    typescript_runner = _prepare_engines(guest_root, node_bin, env)
    versions = _probe_tool_versions(node_bin, cargo_home, python_path, env)
    tools = {
        "python": str(python_path), "python_version": versions["python_version"],
        "rustc": versions["rustc"], "cargo": versions["cargo"],
        "cargo_home": str(cargo_home), "rustup_home": str(rustup_home),
        "node": versions["node"], "node_version": node_version,
        "npm": versions["npm"], "node_bin": str(node_bin),
        "typescript_runner": str(typescript_runner), "home": str(home),
        "tmp": str(temp_root), "path": env["PATH"], "isohome": str(isohome),
    }
    tool_manifest = guest_root / "toolchains.json"
    tool_manifest.write_text(json.dumps(tools, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(tools, sort_keys=True), flush=True)
    return tools


def _prepare_guest_home(input_root: Path, guest_root: Path,
                        guest_home: Path) -> Tuple[Path, Path, Path, Path]:
    guest_home.mkdir(parents=True, exist_ok=True)
    home = guest_home / "home"
    tools_root = guest_home / "toolchains"
    temp_root = guest_home / "tmp"
    for path in (home, tools_root, temp_root, guest_root):
        path.mkdir(parents=True, exist_ok=True)
    staged_isohome = input_root / "isohome"
    isohome = tools_root / "bin/isohome"
    if not staged_isohome.is_file():
        raise nightly_mac_guest.NightlyError(f"staged isohome helper is missing: {staged_isohome}")
    isohome.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(str(staged_isohome), str(isohome))
    os.chmod(str(isohome), 0o555)
    if platform.system() != "Darwin":
        raise nightly_mac_guest.NightlyError("the nightly guest is not macOS")
    if platform.machine().lower() not in ("arm64", "aarch64"):
        raise nightly_mac_guest.NightlyError(f"the nightly guest is not Apple Silicon: {platform.machine()}")
    return home, tools_root, temp_root, isohome


def _copy_engine_inputs(input_root: Path, guest_root: Path) -> None:
    input_engine_a = input_root / "engine-a"
    input_engine_q = input_root / "engine-q"
    nightly_mac_guest.copy_guest_input(input_engine_a, guest_root / "engine-pristine")
    if input_engine_q.is_dir():
        nightly_mac_guest.copy_guest_input(input_engine_q, guest_root / "engine-q-pristine")
    input_purged_data = input_root / "purged-data"
    if input_purged_data.is_dir():
        nightly_mac_guest.copy_guest_input(input_purged_data, guest_root / "purged-data")
    for name in ("game-data-274-engine", "game-data-274-content", "lockstep-engine"):
        source = input_root / name
        if source.is_dir():
            nightly_mac_guest.copy_guest_input(source, guest_root / name)
    input_snapshot = input_root / "nav-snapshot"
    if input_snapshot.is_dir():
        nightly_mac_guest.copy_guest_input(input_snapshot, guest_root / "nav-snapshot")
    guest_mirrors = guest_root / "mirror"
    staged_mirrors = input_root / "submodules"
    if staged_mirrors.is_dir():
        guest_mirrors.mkdir(parents=True, exist_ok=True)
        for mirror in sorted(staged_mirrors.iterdir(), key=lambda path: path.name):
            if mirror.is_dir() and not mirror.is_symlink():
                nightly_mac_guest.copy_guest_input(mirror, guest_mirrors / mirror.name)


def _build_guest_env(home: Path, temp_root: Path, node_bin: Path, cargo_home: Path,
                     rustup_home: Path, tools_root: Path) -> Dict[str, str]:
    path = os.pathsep.join((str(node_bin), str(cargo_home / "bin"), str(tools_root / "bin"),
                            "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"))
    env = os.environ.copy()
    env.update({
        "HOME": str(home), "TMPDIR": str(temp_root), "PATH": path,
        "CARGO_HOME": str(cargo_home), "RUSTUP_HOME": str(rustup_home),
        "NPM_CONFIG_CACHE": str(home.parent / "npm-cache"),
    })
    return env


def _prepare_engines(guest_root: Path, node_bin: Path, env: Dict[str, str]) -> Path:
    for name in ("engine-q-pristine/engine", "lockstep-engine"):
        engine_dir = guest_root / name
        if engine_dir.is_dir():
            if not (engine_dir / "package-lock.json").is_file():
                raise nightly_mac_guest.NightlyError(f"missing engine package-lock.json: {engine_dir}")
            nightly_mac_guest.run_command([str(node_bin / "npm"), "ci", "--ignore-scripts"], cwd=engine_dir, env=env)
            nightly_mac_guest.run_command([str(node_bin / "npm"), "run", "sqlite:migrate"], cwd=engine_dir, env=env)
    # The tree copy deliberately excludes node_modules. Install the locked
    # Engine-TS dependencies needed by the local-data generator in the guest.
    engine_a_dir = guest_root / "engine-pristine" / "engine"
    if not (engine_a_dir / "package-lock.json").is_file():
        raise nightly_mac_guest.NightlyError(f"Engine A package-lock.json is missing: {engine_a_dir}")
    nightly_mac_guest.run_command([str(node_bin / "npm"), "ci", "--ignore-scripts"], cwd=engine_a_dir, env=env)
    world = engine_a_dir / "src/engine/World.ts"
    if world.is_file() and "LOCKSTEP_SOCK" in world.read_text(encoding="utf-8"):
        nightly_mac_guest.run_command([str(node_bin / "npm"), "run", "sqlite:migrate"], cwd=engine_a_dir, env=env)
    engine_274_dir = guest_root / "game-data-274-engine"
    if engine_274_dir.is_dir():
        if not (engine_274_dir / "package-lock.json").is_file():
            raise nightly_mac_guest.NightlyError(f"revision-274 engine package-lock.json is missing: {engine_274_dir}")
        nightly_mac_guest.run_command([str(node_bin / "npm"), "ci", "--ignore-scripts"], cwd=engine_274_dir, env=env)
    typescript_runner = engine_a_dir / "node_modules" / ".bin" / "tsx"
    if not typescript_runner.is_file():
        raise nightly_mac_guest.NightlyError(f"local-data TypeScript runner is missing: {typescript_runner}")
    return typescript_runner


def _probe_tool_versions(node_bin: Path, cargo_home: Path, python_path: Path,
                         env: Dict[str, str]) -> Dict[str, str]:
    rustc = nightly_mac_guest.run_command([str(cargo_home / "bin/rustc"), "+" + nightly_mac_guest.RUST_VERSION, "--version"], env=env).stdout.strip()
    cargo = nightly_mac_guest.run_command([str(cargo_home / "bin/cargo"), "+" + nightly_mac_guest.RUST_VERSION, "--version"], env=env).stdout.strip()
    node = nightly_mac_guest.run_command([str(node_bin / "node"), "--version"], env=env).stdout.strip()
    npm = nightly_mac_guest.run_command([str(node_bin / "npm"), "--version"], env=env).stdout.strip()
    python_version = nightly_mac_guest.run_command([str(python_path), "--version"], env=env).stdout.strip()
    return {"rustc": rustc, "cargo": cargo, "node": node, "npm": npm,
            "python_version": python_version}



def guest_cli(argv: Sequence[str]) -> Optional[int]:
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--guest-bootstrap", nargs=3, metavar=("INPUT", "NIGHTLY_ROOT", "GUEST_HOME"))
    parser.add_argument("--export-runs", nargs=2, metavar=("RUNS_ROOT", "OUTBOX"))
    args, remaining = parser.parse_known_args(list(argv))
    if args.guest_bootstrap:
        guest_bootstrap(*(Path(value) for value in args.guest_bootstrap))
        return 0
    if args.export_runs:
        nightly_mac_guest.export_run_archives(Path(args.export_runs[0]), Path(args.export_runs[1]))
        return 0
    if remaining:
        return None
    return None
