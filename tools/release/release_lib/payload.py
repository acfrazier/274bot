"""The expect.json worker manifest reader and the build payload plan."""

import json
from pathlib import Path

from release_lib.catalog_outcomes import validate_verified_catalog_record
from release_lib.common import ReleaseError, sha256_file
from release_lib.constants import ARCH_NAME, PLATFORMS, TARGET
from release_lib.transport import linux_root, windows_root
from release_lib.gitops import require_commit

__all__ = [
    "worker_expect",
    "verify_file_record",
    "package_base",
    "release_base",
    "selected_platforms",
    "render_build_plan",
]


def worker_expect(root, commit, platform):
    expect_path = Path(root) / "expect.json"
    if not expect_path.is_file():
        raise ReleaseError(f"missing worker manifest: {expect_path}")
    expect = json.loads(expect_path.read_text())
    if expect.get("schema") != 3:
        raise ReleaseError("unsupported expect.json schema")
    if expect.get("host_commit") != commit:
        raise ReleaseError("worker commit does not match expect.json")
    require_commit(expect.get("client_commit"), "expected client commit")
    validate_verified_catalog_record(expect.get("verified_catalog"))
    if platform not in PLATFORMS:
        raise ReleaseError(f"unsupported platform: {platform}")
    return expect


def verify_file_record(path, record, label):
    if not Path(path).is_file():
        raise ReleaseError(f"missing {label}: {path}")
    actual = {"sha256": sha256_file(path), "bytes": Path(path).stat().st_size}
    if actual != record:
        raise ReleaseError(f"{label} digest mismatch: {actual} != {record}")


def package_base(expect, platform):
    return f"274bot-{expect['version']}-{ARCH_NAME[platform]}"


def release_base(tag, platform):
    """Final package name. A patch tag (0.1.9.1 on crate version 0.1.9) names
    the package so it cannot collide with the base release's archives."""
    return f"274bot-{tag}-{ARCH_NAME[platform]}"


def selected_platforms(value):
    return PLATFORMS if value == "all" else (value,)


def render_build_plan(args, commit, client_commit, version):
    platforms = []
    selected = selected_platforms(args.platform)
    cargo = "cargo build --locked --release -p panel --bin panel-play -p tui --bin tui-play"
    for platform in selected:
        if platform == "macos":
            executor = "local macOS"
            transport = "none"
        elif platform == "linux":
            executor = args.linux_host
            transport = "OpenSSH ssh/scp"
        else:
            executor = args.windows_host or "${RELEASE_WINDOWS_HOST}"
            transport = "tools/release/windows-ssh.py"
        platforms.append({
            "platform": platform,
            "executor": executor,
            "transport": transport,
            "target": TARGET[platform],
            "package": f"274bot-{version}-{ARCH_NAME[platform]}",
            "steps": [
                "transfer source.tar.gz, inputs.tar.gz, expect.json, and the worker",
                "verify the exact source archive SHA-256 receipt",
                "extract into a fresh per-commit workspace",
                "set both revisions' GAME_DATA roots and RS2B0T to the transported local inputs",
                "derive verified scripts from nightly and upstream e2e oracle passes "
                "against the exact catalog source",
                "embed one verified-catalog.txt list into inputs.tar.gz for every worker",
                "run python tools/local-data/build.py before the product build",
                "set BOT_NAV_BUILD=require",
                "set CARGO_HOME to the request-local worker cache at cache/cargo",
                "clean the API target to force fresh compiled-cfg evidence",
                cargo + " --message-format=json-render-diagnostics",
                "require the API embedded-game-data feature and reject no_local_game_data",
                "write the same-build per-file receipt and run package.py",
            ],
        })
    work_dir = Path(args.work_dir).resolve() if args.work_dir else None
    platform_roots = {}
    for platform in selected:
        if platform == "macos":
            root = work_dir / commit / platform if work_dir else None
        elif platform == "linux":
            root = (
                linux_root(args, commit)
                if args.linux_remote_root is not None
                else None
            )
        else:
            root = (
                windows_root(args, commit)
                if args.windows_remote_root is not None
                else None
            )
        platform_roots[platform] = str(root) if root is not None else None
    return {
        "mode": "dry-run",
        "action": "build",
        "host_commit": commit,
        "client_commit": client_commit,
        "version": version,
        "revision": int(args.revision),
        "source": "git archive of the exact host commit plus its exact client gitlink",
        "inputs": {
            "GAME_DATA_274_ENGINE": "game-data/274/engine",
            "GAME_DATA_274_CONTENT": "game-data/274/content",
            "GAME_DATA_289_ENGINE": "game-data/289/engine",
            "GAME_DATA_289_CONTENT": "game-data/289/content",
            "GAME_DATA_377_ENGINE": "game-data/377/engine (optional unless --revision 377)",
            "GAME_DATA_377_CONTENT": "game-data/377/content (optional unless --revision 377)",
            "RS2B0T": "rs2b0t",
            "snapshot": (
                "${SNAPSHOT_ROOT}/${SNAPSHOT_VERSION} for the revision-289 map bundle"
            ),
            "snapshot_377": (
                "${SNAPSHOT_377_ROOT}/${SNAPSHOT_377_VERSION} for the 377 map bundle "
                "(optional unless 377 game data is given)"
            ),
            "verified_catalog": {
                "nightly_summary": (
                    str(args.nightly_summary)
                    if getattr(args, "nightly_summary", None) else None
                ),
                "upstream_e2e_verdict": (
                    str(args.upstream_e2e_verdict)
                    if getattr(args, "upstream_e2e_verdict", None) else None
                ),
                "worker_environment": "BOT_VERIFIED_CATALOG",
                "missing_or_invalid_evidence": "empty list; all catalog entries remain unverified",
            },
            "identity": "local game inputs are transported without content digests or pins",
        },
        "staging": {
            "work_dir": str(work_dir) if work_dir else None,
            "platform_roots": platform_roots,
            "cargo_home": "{worker_root}/cache/cargo",
        },
        "platforms": platforms,
        "not_performed": ["build", "notarize", "tag", "push", "publish"],
    }
