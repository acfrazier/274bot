#!/usr/bin/env python3
"""The in-tree nightly contract: one JSON object per subcommand, stdlib only.

The host runner asks a tested tree for its facts through this file instead
of guessing them. Every subcommand prints exactly one JSON object whose
first key is ``"contract": 1``, so the host can tell a contract tree from a
legacy one at a glance. Nothing here imports outside the standard library:
this file runs against trees that may predate the runner's own support
package, and a contract that needs the runner is no contract at all.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

CONTRACT = 1
FRONTENDS = (("tui", "tui-harness"), ("panel", "panel-harness"))
FRONTEND_FEATURES = ("scenario-luau", "live-harness")
CELL_CAPS_S = {"jive_kbd": 3600, "quester_queue": 7500}
GATE_FEATURES = "host-play/live-harness,host-play/test-support,script/path-schema"
VENDOR = ["--manifest-path", "vendor/fr-client-rust/Cargo.toml"]
NAV_NAMES = ("274bot.navpack", "274bot.navflags")


def repo_root() -> Path:
    """The tree this file ships in: tools/nightly/tree_entry.py -> two up."""
    return Path(__file__).resolve().parents[2]


def emit(payload: dict) -> None:
    """Print one contract object; ``contract`` is always the first key."""
    print(json.dumps({"contract": CONTRACT, **payload}))


def _declared_features(tree: Path, package: str) -> list[str]:
    manifest = tree / "crates" / package / "Cargo.toml"
    if not manifest.is_file():
        return []
    text = manifest.read_text(encoding="utf-8")
    return [feature for feature in FRONTEND_FEATURES
            if re.search(rf"(?m)^{re.escape(feature)}\s*=", text) is not None]


def describe(tree: Path) -> dict:
    frontends = {name: {"package": name, "bin": binary, "features": _declared_features(tree, name)}
                 for name, binary in FRONTENDS}
    # build_uses_catalog is additive: trees whose tree_entry.py predates the
    # field omit it and the runner defaults to True (their generator still
    # reads the rs2b0t catalog). Only an explicit False frees a tree from it.
    return {"frontends": frontends, "cell_caps_s": dict(CELL_CAPS_S),
            "build_uses_catalog": False}


def _block(text: str, marker: str) -> str:
    start = text.index(marker)
    return text[start:text.index("\n];", start)]


def _table_cells(block: str) -> list[str]:
    names = re.findall(r'Entry::(?:new|fallible)\(\s*"([A-Za-z0-9_]+)"', block)
    entries = len(re.findall(r'Entry::(?:new|fallible)\(', block))
    if not names or len(names) != entries:
        raise RuntimeError(f"parsed {len(names)} names from {entries} REGISTRY entries")
    return names


def _file_cells(block: str) -> list[str]:
    names = re.findall(r'FileEntry\s*\{\s*name\s*:\s*"([A-Za-z0-9_]+)"', block)
    entries = len(re.findall(r"FileEntry\s*\{", block))
    if len(names) != entries:
        raise RuntimeError(f"parsed {len(names)} names from {entries} FILE_REGISTRY entries")
    return names


def cells(tree: Path) -> list[str]:
    text = (tree / "crates" / "scenario" / "src" / "catalog.rs").read_text(encoding="utf-8")
    names = _table_cells(_block(text, "const REGISTRY: &[Entry] = &["))
    file_start = text.find("const FILE_REGISTRY: &[FileEntry] = &[")
    if file_start >= 0:
        seen = set(names)
        for name in _file_cells(text[file_start:text.index("\n];", file_start)]):
            if name not in seen:
                names.append(name)
                seen.add(name)
    return names


def data_plan(tree: Path, revision: str) -> dict:
    required = [f"target/local-data/nav/{revision}/{name}" for name in NAV_NAMES]
    return {"required_outputs": required}


def _script_load_lane(tree: Path) -> list[str]:
    if (tree / "crates" / "script-js" / "Cargo.toml").is_file():
        return ["test", "--locked", "-p", "script-js", "--tests", "--no-fail-fast"]
    return ["test", "--locked", "-p", "script", "--features", "load", "--tests", "--no-fail-fast"]


def _fmt_lanes(tree: Path, pattern: str, prefix: str) -> list[dict]:
    return [{"name": f"{prefix}-{manifest.parent.name}",
             "args": ["fmt", "--manifest-path", str(manifest), "--", "--check"]}
            for manifest in sorted(tree.glob(pattern))]


def lanes(tree: Path) -> list[dict]:
    has_vendor = (tree / "vendor" / "fr-client-rust" / "Cargo.toml").is_file()
    client_build = ["build", "--locked", *VENDOR, "--workspace"] if has_vendor else ["build", "--locked", "-p", "client"]
    client_clippy = (
        ["clippy", "--locked", *VENDOR, "--workspace", "--all-targets", "--", "-D", "warnings"]
        if has_vendor
        else ["clippy", "--locked", "-p", "client", "--all-targets", "--", "-D", "warnings"]
    )
    client_test = (
        ["test", "--locked", *VENDOR, "--workspace", "--no-fail-fast"]
        if has_vendor
        else ["test", "--locked", "-p", "client", "--no-fail-fast"]
    )
    specs = [
        ("build", ["build", "--locked", "--workspace", "--all-targets", "--features", GATE_FEATURES]),
        ("build-vendor", client_build),
        ("clippy", ["clippy", "--locked", "--workspace", "--all-targets", "--features", GATE_FEATURES,
                    "--", "-D", "warnings"]),
        ("clippy-vendor", client_clippy),
        ("test-workspace", ["test", "--locked", "--workspace", "--no-fail-fast"]),
        ("test-vendor", client_test),
        ("test-script-load", _script_load_lane(tree)),
        ("test-script-no-default", ["test", "--locked", "-p", "script", "--no-default-features",
                                    "--no-fail-fast"]),
        ("test-host-play-memory", ["test", "--locked", "-p", "host-play", "--features", "memory-profile",
                                   "--no-fail-fast"]),
        ("test-host-play-memory-no-alloc", ["test", "--locked", "-p", "host-play", "--features",
                                            "memory-profile-no-alloc", "--lib", "--no-fail-fast"]),
        ("test-host-performance", ["test", "--locked", "-p", "host", "--features", "performance-profile",
                                   "--no-fail-fast"]),
        ("test-panel-memory", ["test", "--locked", "-p", "panel", "--features", "memory-profile",
                               "--no-fail-fast"]),
        ("test-panel-render-diagnostics", ["test", "--locked", "-p", "panel", "--features",
                                           "render-diagnostics", "--lib", "--no-fail-fast"]),
        ("test-tui-memory", ["test", "--locked", "-p", "tui", "--features", "memory-profile", "--no-fail-fast"]),
    ]
    result = [{"name": name, "args": args} for name, args in specs]
    result += _fmt_lanes(tree, "crates/*/Cargo.toml", "fmt")
    if has_vendor:
        result += _fmt_lanes(tree, "vendor/fr-client-rust/crates/*/Cargo.toml", "fmt-vendor")
    return result


_PARENT = argparse.ArgumentParser(add_help=False)
_PARENT.add_argument("--tree", default=None, help="tree root (default: this file's repo)")


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("describe", parents=[_PARENT])
    sub.add_parser("cells", parents=[_PARENT])
    plan = sub.add_parser("data-plan", parents=[_PARENT])
    plan.add_argument("--revision", required=True)
    sub.add_parser("lanes", parents=[_PARENT])
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    tree = Path(args.tree).resolve() if args.tree else repo_root()
    if args.command == "describe":
        emit(describe(tree))
    elif args.command == "cells":
        emit({"cells": cells(tree)})
    elif args.command == "data-plan":
        emit(data_plan(tree, args.revision))
    else:
        emit({"lanes": lanes(tree)})
    return 0


if __name__ == "__main__":
    sys.exit(main())