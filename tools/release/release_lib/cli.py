"""The release CLI parser: one subcommand builder per action, assembled by
build_parser()."""

import argparse
import os
from pathlib import Path


from release_lib.constants import GAME_DATA_ENV, PLATFORMS


def add_transport_arguments(parser):
    parser.add_argument("--linux-host", default=os.environ.get("RELEASE_LINUX_HOST", "274bot-builder"))
    parser.add_argument(
        "--linux-remote-root",
        default=os.environ.get("RELEASE_LINUX_ROOT"),
        help="absolute POSIX request evidence directory on the Linux builder",
    )
    parser.add_argument("--linux-identity", type=Path, default=os.environ.get("RELEASE_LINUX_IDENTITY"))
    parser.add_argument("--linux-known-hosts", type=Path,
                        default=os.environ.get("RELEASE_LINUX_KNOWN_HOSTS"))
    parser.add_argument("--windows-host", default=os.environ.get("RELEASE_WINDOWS_HOST"))
    parser.add_argument(
        "--windows-remote-root",
        default=os.environ.get("RELEASE_WINDOWS_ROOT"),
        help="absolute drive-qualified request evidence directory on the Windows builder",
    )
    parser.add_argument("--windows-identity", type=Path,
                        default=os.environ.get("RELEASE_WINDOWS_IDENTITY"))
    parser.add_argument("--windows-known-hosts", type=Path,
                        default=os.environ.get("RELEASE_WINDOWS_KNOWN_HOSTS"))


def _add_game_data_arguments(parser):
    """One --game-data-* path argument per env var, defaulting to the
    variable's current value."""
    for name in GAME_DATA_ENV:
        parser.add_argument(
            "--" + name.lower().replace("_", "-"),
            dest=name.lower(),
            type=Path,
            default=os.environ.get(name),
        )


def _build_parser(commands):
    build = commands.add_parser("build", help="transport local inputs and build/package natively")
    build.add_argument("--commit", required=True)
    build.add_argument("--platform", choices=(*PLATFORMS, "all"), required=True)
    build.add_argument("--dry-run", action="store_true", help="print the complete plan; change nothing")
    build.add_argument("--repo-root", type=Path)
    build.add_argument("--client-root", type=Path)
    build.add_argument("--work-dir", type=Path)
    _add_game_data_arguments(build)
    build.add_argument("--snapshot-root", type=Path)
    build.add_argument("--snapshot-version")
    build.add_argument("--snapshot-377-root", type=Path)
    build.add_argument("--snapshot-377-version")
    build.add_argument(
        "--nightly-summary",
        type=Path,
        help="nightly summary.json with source-bound catalog cell results",
    )
    build.add_argument(
        "--upstream-e2e", dest="upstream_e2e_verdict",
        type=Path,
        help="upstream rs2b0t e2e V8 oracle verdict.json run against the --rs2b0t checkout",
    )
    build.add_argument("--revision", choices=("274", "289", "377"), default="289")
    build.add_argument("--jobs", type=int, default=4)
    build.add_argument("--app-profile", default="rs2b2t")
    build.add_argument("--sign-identity", default=os.environ.get("RELEASE_SIGN_IDENTITY"))
    build.add_argument("--keychain", type=Path,
                       default=os.environ.get("RELEASE_KEYCHAIN"),
                       help="macOS keychain path for identity lookup and signing")
    build.add_argument("--rusty-v8-archive", default=os.environ.get("RUSTY_V8_ARCHIVE"))
    build.add_argument("--reset-prepared", action="store_true",
                       help="discard and recreate the shared source/input payload")
    build.add_argument("--force-platform", action="store_true",
                       help="discard selected platform staging before rebuilding")
    build.add_argument("--worker-root", type=Path, help=argparse.SUPPRESS)
    add_transport_arguments(build)


def _finalize_parser(commands):
    finalize = commands.add_parser("finalize", help="notarize when needed, manifest, and archive")
    finalize.add_argument("--commit", required=True)
    finalize.add_argument("--platform", choices=(*PLATFORMS, "all"), required=True)
    finalize.add_argument("--dry-run", action="store_true", help="print the complete plan; change nothing")
    finalize.add_argument("--work-dir", type=Path)
    finalize.add_argument("--artifact-dir", type=Path)
    finalize.add_argument("--release-notes", type=Path)
    finalize.add_argument("--tag")
    finalize.add_argument("--notary-profile", default=os.environ.get("RELEASE_NOTARY_PROFILE", "274bot"))
    finalize.add_argument("--notarization-id", help=argparse.SUPPRESS)
    finalize.add_argument("--worker-root", type=Path, help=argparse.SUPPRESS)
    add_transport_arguments(finalize)


def _verify_parser(commands):
    verify = commands.add_parser("verify", help="verify extracted packages and native requirements")
    verify.add_argument("--commit", required=True)
    verify.add_argument("--platform", choices=(*PLATFORMS, "all"), required=True)
    verify.add_argument("--dry-run", action="store_true", help="print the complete plan; change nothing")
    verify.add_argument("--artifact-dir", type=Path)
    verify.add_argument("--archive", type=Path, help=argparse.SUPPRESS)
    verify.add_argument("--worker-root", type=Path, help=argparse.SUPPRESS)
    add_transport_arguments(verify)


def _clean_parser(commands):
    clean = commands.add_parser(
        "clean", help="reset retry state or retain only packages and receipts"
    )
    clean.add_argument("--commit", required=True)
    clean.add_argument("--platform", choices=(*PLATFORMS, "all"), default="all")
    clean.add_argument("--work-dir", type=Path)
    clean.add_argument(
        "--mode", choices=("reset-prepared", "reset-platform", "retain"), required=True
    )
    clean.add_argument("--worker-root", type=Path, help=argparse.SUPPRESS)
    add_transport_arguments(clean)


def build_parser(description):
    result = argparse.ArgumentParser(description=description)
    commands = result.add_subparsers(dest="command", required=True)
    _build_parser(commands)
    _finalize_parser(commands)
    _verify_parser(commands)
    _clean_parser(commands)
    return result
