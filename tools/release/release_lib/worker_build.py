"""The worker build steps: input verification, local-data bootstrap, the
native Cargo build, artifact collection, the build receipt, and the
package.py command assembly."""

import datetime
import json
import shutil
import subprocess
import sys
from pathlib import Path

from release_lib.common import ReleaseError, sha256_file, write_json
from release_lib.constants import NAV_NAMES, TARGET
from release_lib.payload import package_base

__all__ = [
    "worker_bootstrap_environment",
    "worker_bootstrap",
    "worker_native_build",
    "worker_bundle_377",
    "worker_require_game_data",
    "worker_artifacts",
    "worker_build_receipt",
    "worker_package_command",
    "worker_finish",
    "worker_macos_package_arguments",
    "worker_map_package_arguments",
]


def worker_bootstrap_environment(environment):
    """The bootstrap environment: find Bun before the macOS linker
    environment removes package-manager directories from PATH. Cargo keeps
    that restricted PATH during bootstrap."""
    bootstrap_environment = environment.copy()
    bun = shutil.which("bun")
    if bun is not None:
        bootstrap_environment["BUN_EXECUTABLE"] = bun
    return bootstrap_environment


def worker_bootstrap(args, root, source, environment):
    """Run tools/local-data/build.py under the worker environment and
    record its exit code; refuse the worker when it fails."""
    bootstrap_environment = worker_bootstrap_environment(environment)
    bootstrap_log = root / f"{args.platform}-local-data.log"
    bootstrap_command = [
        sys.executable,
        source / "tools/local-data/build.py",
    ]
    with bootstrap_log.open("w") as log:
        bootstrap = subprocess.run(
            bootstrap_command,
            cwd=source,
            env=bootstrap_environment,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=False,
        )
    write_json(
        root / f"{args.platform}-local-data-exit.json",
        {"exit_code": bootstrap.returncode},
    )
    if bootstrap.returncode:
        raise ReleaseError(f"local data bootstrap failed; see {bootstrap_log}")


def worker_native_build(args, root, source, environment):
    """Force a fresh API build, then the release Cargo build; record the
    exit code and refuse the worker when either fails."""
    command = [
        "cargo", "build", "--locked", "--release",
        "-p", "panel", "--bin", "panel-play",
        "-p", "tui", "--bin", "tui-play",
        "--message-format=json-render-diagnostics",
    ]
    log_path = root / f"{args.platform}-build.log"
    with log_path.open("w") as log:
        clean = subprocess.run(
            ["cargo", "clean", "-p", "api"],
            cwd=source,
            env=environment,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=False,
        )
        if clean.returncode:
            raise ReleaseError(f"could not force a fresh API build; see {log_path}")
        result = subprocess.run(
            command,
            cwd=source,
            env=environment,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=False,
        )
    write_json(root / f"{args.platform}-build-exit.json", {"exit_code": result.returncode})
    if result.returncode:
        raise ReleaseError(f"native build failed; see {log_path}")
    return log_path


def worker_bundle_377(expect, inputs):
    """Whether this worker bundles the revision-377 map and game data."""
    return bool(expect.get("bundle_377")) or expect["revision"] == 377 or (
        (inputs / "game-data/377/engine").is_dir()
        and (inputs / "game-data/377/content").is_dir()
    )


def worker_require_game_data(args, log_path, source, bundle_377, require_game_data):
    """Refuse the worker unless Cargo embedded the game data this worker
    needs, and the 377 game data file is present when 377 is bundled.
    `require_game_data` is the caller's require_embedded_game_data, so a
    patched release.require_embedded_game_data is what runs."""
    if bundle_377:
        require_game_data(log_path, require_377=True)
        game_data_377 = source / "crates/api/data/game-data/377.json"
        if not game_data_377.is_file():
            raise ReleaseError(f"build omitted required revision-377 game data: {game_data_377}")
    else:
        require_game_data(log_path)


def worker_artifacts(platform, expect, target, bundle_377):
    """The built executables and nav packs, with the extra 377 nav revision
    appended when a non-377 worker bundles 377."""
    profile = target / "release"
    suffix = ".exe" if platform == "windows" else ""
    artifacts = [profile / (name + suffix) for name in ("panel-play", "tui-play")]
    artifacts += [profile / "nav" / str(expect["revision"]) / name for name in NAV_NAMES]
    extra_nav_revisions = []
    if bundle_377 and expect["revision"] != 377:
        extra_nav_revisions.append("377")
        artifacts += [profile / "nav" / "377" / name for name in NAV_NAMES]
    for path in artifacts:
        if not path.is_file():
            raise ReleaseError(f"build omitted required artifact: {path}")
    return profile, artifacts, extra_nav_revisions


def worker_build_receipt(args, root, expect, profile, artifacts, rustc):
    """Record the same-build receipt: every artifact's SHA-256, relative to
    the release profile. `rustc` is the caller's rustc -Vv output, so a
    patched release.run is what produced it."""
    receipt = {
        "host_commit": expect["host_commit"],
        "client_commit": expect["client_commit"],
        "target": TARGET[args.platform],
        "rustc": rustc,
        "features": "default",
        "built_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "files": {
            path.relative_to(profile).as_posix(): sha256_file(path) for path in artifacts
        },
    }
    receipt_path = root / f"{args.platform}-build-receipt.json"
    write_json(receipt_path, receipt)
    return receipt_path


def worker_package_command(args, root, source, expect, profile, *,
                           receipt_path, extra_nav_revisions):
    """The package.py command for this worker's staged profile."""
    output = root / package_base(expect, args.platform)
    package_command = [
        sys.executable,
        source / "tools/release/package.py",
        "--platform", args.platform,
        "--input", profile,
        "--output", output,
        "--build-receipt", receipt_path,
        "--revision", str(expect["revision"]),
    ]
    for extra_rev in extra_nav_revisions:
        package_command += ["--extra-revision", extra_rev]
    return package_command


def worker_finish(args, root, expect, receipt_path, package_command,
                  *, source, environment, run):
    """Run this worker's package command and write the build-result record;
    `run` is the caller's command runner, so a patched release.run
    executes the package step."""
    run(package_command, cwd=source, env=environment)
    result_record = {
        "platform": args.platform,
        "package": Path(package_command[package_command.index("--output") + 1]).name,
        "receipt": receipt_path.name,
        "host_commit": expect["host_commit"],
        "client_commit": expect["client_commit"],
    }
    write_json(root / f"{args.platform}-build-result.json", result_record)
    print(json.dumps(result_record, indent=2, sort_keys=True))


def worker_macos_package_arguments(args, package_command):
    """Add the macOS signing arguments; a macOS release build requires an
    identity."""
    if args.platform != "macos":
        return
    if not args.sign_identity:
        raise ReleaseError("macOS release build requires --sign-identity")
    package_command += ["--app-profile", args.app_profile, "--sign-identity", args.sign_identity]
    if args.keychain:
        package_command += ["--keychain", str(args.keychain)]


def worker_map_package_arguments(package_command, expect, inputs, bundle_377):
    """Add the map-bundle arguments: the primary revision's cache and
    snapshot, and the 377 pair when a non-377 worker bundles 377."""
    has_377_snapshot = (
        bool(expect.get("snapshot_377_version")) or (inputs / "snapshots-377").is_dir()
    )
    if expect["revision"] == 289 or (expect["revision"] == 377 and has_377_snapshot):
        snapshots = "snapshots-377" if expect["revision"] == 377 else "snapshots"
        selected_engine = inputs / f"game-data/{expect['revision']}/engine"
        package_command += [
            "--map-cache", selected_engine / "data/pack/client",
            "--map-unpack", inputs / snapshots,
        ]
    if bundle_377 and expect["revision"] != 377 and has_377_snapshot:
        package_command += [
            "--extra-map-cache", f"377={inputs / 'game-data/377/engine/data/pack/client'}",
            "--extra-map-unpack", f"377={inputs / 'snapshots-377'}",
        ]
    return package_command
