"""The macOS build environment allowlist and the native build environment
shared by every worker platform."""

import os
import re
from pathlib import Path

from release_lib.catalog_outcomes import verify_verified_catalog_file
from release_lib.common import ReleaseError

__all__ = [
    "MACOS_DEPLOYMENT_TARGET",
    "MACOS_SYSTEM_PATH_DIRS",
    "MACOS_PASSTHROUGH_ENV",
    "MACOS_DEVELOPER_DIRS",
    "macos_build_path",
    "valid_macos_developer_dir",
    "macos_allowlisted_env",
    "native_build_environment",
]

# The documented macOS floor. One constant feeds the manifest line in
# runtime_requirements, the MACOSX_DEPLOYMENT_TARGET the worker pins, and
# the minos limit verification enforces, so the three cannot drift apart.
MACOS_DEPLOYMENT_TARGET = "11.0"

# The macOS builder is a developer machine whose login PATH puts MacPorts
# (/opt/local/bin) and Homebrew ahead of /usr/bin. Anything found through
# that PATH -- MacPorts' pkg-config answers `-L/opt/local/lib` for bzip2 --
# or through an inherited search-path/toolchain variable can link a shipped
# binary against libraries users' Macs do not have, or move it off the
# pinned toolchain. A denylist of RUSTUP_TOOLCHAIN, CCC_OVERRIDE_OPTIONS,
# and future <LIB>_DIR variables is not closed, so the macOS environment is
# an allowlist built from empty. CARGO_HOME/RUSTUP_HOME are the toolchain
# exception: PATH uses CARGO_HOME/bin when set (HOME/.cargo/bin otherwise),
# while native_build_environment replaces CARGO_HOME with a request-local
# cache to keep caller Cargo configuration out. SDKROOT stays unset for
# xcrun; otool checks final links.
MACOS_SYSTEM_PATH_DIRS = ("/usr/bin", "/bin", "/usr/sbin", "/sbin")
# The ordinary passthroughs are linkage-neutral or needed to identify the
# build user (USER/LOGNAME, TMPDIR, LANG/LC_*) or proxy variables for Cargo.
# CARGO_HOME/RUSTUP_HOME are the toolchain exception documented above.
# PATH, HOME and MACOSX_DEPLOYMENT_TARGET are always constructed;
# DEVELOPER_DIR is copied only after validation.
MACOS_PASSTHROUGH_ENV = (
    "USER", "LOGNAME", "TMPDIR", "LANG",
    "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
    "http_proxy", "https_proxy", "all_proxy", "no_proxy",
    "CARGO_HOME", "RUSTUP_HOME",
)
MACOS_DEVELOPER_DIRS = re.compile(
    r"^(?:/Library/Developer/CommandLineTools"
    r"|/Applications/[^/]+\.app/Contents/Developer)$"
)


def macos_build_path(home, cargo_home=None):
    """The only PATH a macOS build runs with: Cargo shim, then system."""
    cargo_home = Path(cargo_home) if cargo_home else Path(home) / ".cargo"
    return os.pathsep.join(
        [str(cargo_home / "bin"), *MACOS_SYSTEM_PATH_DIRS]
    )


def valid_macos_developer_dir(value):
    """True only for an existing Apple developer directory: the Command
    Line Tools or an Xcode app's Contents/Developer. Any other value is
    how a non-Apple toolchain would get into the link, so it is dropped
    and xcrun falls back to xcode-select."""
    return (
        MACOS_DEVELOPER_DIRS.match(value) is not None
        and Path(value).is_dir()
    )


def macos_allowlisted_env(source=None):
    """Build the macOS environment from justified passthroughs and pins."""
    source = os.environ if source is None else source
    environment = {
        name: source[name]
        for name in MACOS_PASSTHROUGH_ENV
        if name in source
    }
    environment.update({
        name: value
        for name, value in source.items()
        if name.startswith("LC_")
    })
    developer_dir = source.get("DEVELOPER_DIR")
    if developer_dir and valid_macos_developer_dir(developer_dir):
        environment["DEVELOPER_DIR"] = developer_dir
    home = Path(source.get("HOME") or Path.home())
    environment["HOME"] = str(home)
    environment["PATH"] = macos_build_path(home, source.get("CARGO_HOME"))
    environment["MACOSX_DEPLOYMENT_TARGET"] = MACOS_DEPLOYMENT_TARGET
    return environment


def native_build_environment(expect, root, target, platform, rusty_v8_archive=None):
    if platform == "macos":
        # Allowlist from empty (see macos_allowlisted_env); the worker's
        # own pinned keys below are the only other entries.
        environment = macos_allowlisted_env()
    else:
        environment = os.environ.copy()
        environment.pop("RUSTY_V8_ARCHIVE", None)
    local_inputs = Path(root)
    verified_record = expect.get("verified_catalog")
    verified_catalog = (
        b""
        if verified_record is None
        else verify_verified_catalog_file(local_inputs, verified_record)
    )
    game_data = local_inputs / "game-data"
    for revision in ("274", "289"):
        environment[f"GAME_DATA_{revision}_ENGINE"] = str(
            game_data / revision / "engine"
        )
        environment[f"GAME_DATA_{revision}_CONTENT"] = str(
            game_data / revision / "content"
        )
    engine_377 = game_data / "377" / "engine"
    content_377 = game_data / "377" / "content"
    bundle_377 = bool(expect.get("bundle_377")) or expect["revision"] == 377 or (
        engine_377.is_dir() and content_377.is_dir()
    )
    if bundle_377:
        environment["GAME_DATA_377_ENGINE"] = str(engine_377)
        environment["GAME_DATA_377_CONTENT"] = str(content_377)
    selected = str(expect["revision"])
    environment.update({
        "BOT_NAV_REVISION": selected,
        "BOT_NAV_BUILD": "require",
        "BOT_NAV_SNAPSHOT_ROOT": str(
            local_inputs / ("snapshots-377" if expect["revision"] == 377 else "snapshots")
        ),
        "RS2B0T": str(local_inputs / "rs2b0t"),
        "BOT_VERIFIED_CATALOG": verified_catalog.decode("utf-8"),
        "CARGO_HOME": str(Path(target).parent / "cargo"),
        "CARGO_TARGET_DIR": str(target),
        "CARGO_BUILD_JOBS": str(expect["jobs"]),
        "CARGO_INCREMENTAL": "0",
    })
    obsolete = (
        "BOT_NAV_ENGINE_DIR",
        "BOT_NAV_CONTENT_DIR",
        "ENGINE_DIR",
        "CONTENT_DIR",
    )
    for name in obsolete:
        environment.pop(name, None)
    environment.pop("GAME_DATA_289_PREREQ_CROSSINGS", None)
    if bundle_377 and expect["revision"] != 377:
        environment["BOT_NAV_EXTRA_REVISIONS"] = "377"
    else:
        environment.pop("BOT_NAV_EXTRA_REVISIONS", None)
    if platform != "macos":
        environment["PATH"] = (
            str(Path.home() / ".cargo/bin") + os.pathsep + environment.get("PATH", "")
        )
    if platform == "windows":
        if not rusty_v8_archive:
            raise ReleaseError("Windows build requires --rusty-v8-archive")
        environment["RUSTY_V8_ARCHIVE"] = rusty_v8_archive
    return environment
