#!/usr/bin/env python3
"""Keep each surface's runtime out of every product build that lacks its feature,
and the retired JS embedder out of every build.

The products are panel, tui and host-play. Each builds in four compositions:
both script surfaces (the default features), JS only, Luau only, and neither.
A composition's dependency graph (normal and build edges) must hold every crate
of the surfaces it compiles in and no crate of the others. A build without a
surface then has none of its code. The build edges count because `luau0-src`
compiles the Luau VM from source for `mlua-sys`.

Script paint needs the raster crates. The front ends get them from either
surface, through frontend-core, and host-play gets them from JS alone. Panel's
unchanged Wayland window decorations may also use tiny-skia/ab_glyph, only
through winit -> sctk-adwaita. No other workspace crate may feed that origin.

The JS surface embeds V8 directly. No product build may have the embedder
crates it replaced, and script-js itself may not depend on an async runtime:
an isolate runs on its own thread and waits on game ticks.
"""
from __future__ import annotations

import json
import re
import subprocess
import sys

PRODUCTS = ("panel", "tui", "host-play")
# The crates that only one surface brings in.
SURFACE_CRATES = {
    "js": ("script-js", "v8", "deno_ast", "flatbuffers"),
    "luau": ("script-luau", "mlua", "mlua-sys", "luau0-src"),
}
# The retired JS embedder. No product build has these, with or without JS.
RETIRED = ("rustyscript", "deno_core", "serde_v8")
# The async runtime that only the retired embedder used. script-js has none.
SCRIPT_JS_FORBIDDEN = ("tokio",)
RASTER = ("tiny-skia", "ab_glyph")
WINDOW_RASTER = set(RASTER)
# Composition name -> (cargo feature arguments, the surfaces that it compiles in).
COMPOSITIONS = {
    "both": ((), frozenset({"js", "luau"})),
    "js-only": (("--no-default-features", "--features", "js"), frozenset({"js"})),
    "luau-only": (("--no-default-features", "--features", "luau"), frozenset({"luau"})),
    "neither": (("--no-default-features",), frozenset()),
}


def rules(product: str, surfaces: frozenset[str]) -> tuple[tuple[str, ...], tuple[str, ...]]:
    """Return the crates that one product must have and must not have."""
    required = tuple(name for surface in sorted(surfaces) for name in SURFACE_CRATES[surface])
    forbidden = RETIRED + tuple(
        name for surface in sorted(SURFACE_CRATES) if surface not in surfaces for name in SURFACE_CRATES[surface]
    )
    raster_surfaces = {"js", "luau"} if product in ("panel", "tui") else {"js"}
    if not surfaces & raster_surfaces:
        forbidden += RASTER
    return required, forbidden


def inverse_paths(text: str) -> list[tuple[str, ...]]:
    """Read complete cargo-tree --prefix depth --no-dedupe rootward paths."""
    paths: list[tuple[str, ...]] = []
    stack: list[str] = []
    for line in text.splitlines():
        if not line.strip():
            continue
        match = re.fullmatch(r"(\d+)([A-Za-z0-9_-]+) v\S+(?: .*)?", line)
        if match is None or "(*)" in line:
            raise ValueError(f"incomplete or unrecognized inverse tree line: {line}")
        depth, package = int(match[1]), match[2]
        if depth > len(stack):
            raise ValueError(f"inverse tree skips a parent: {line}")
        if depth < len(stack):
            paths.append(tuple(stack))
        del stack[depth:]
        stack.append(package)
    if stack:
        paths.append(tuple(stack))
    return paths


def check_origin(
    product: str, dependency: str, text: str, workspace: set[str]
) -> list[tuple[str, ...]]:
    paths = inverse_paths(text)
    if not paths:
        return []
    if product != "panel" or dependency not in WINDOW_RASTER:
        raise ValueError(f"{product}: unexpected native dependency {dependency}")
    for path in paths:
        if path[:3] != (dependency, "sctk-adwaita", "winit") or path[-1] != product:
            raise ValueError(f"{product}: disallowed {dependency} origin: {' <- '.join(path)}")
        if workspace.intersection(path[1:-1]):
            raise ValueError(f"{product}: workspace crate feeds window raster: {' <- '.join(path)}")
    return paths


def cargo(*args: str, absent_ok: bool = False) -> str:
    """Run cargo. With `absent_ok`, a package that the resolve lacks reads as an empty tree."""
    command = ["cargo", *args]
    print("+ " + " ".join(command), flush=True)
    process = subprocess.run(command, text=True, capture_output=True, check=False)
    if process.stdout:
        print(process.stdout, end="", flush=True)
    if process.stderr:
        print(process.stderr, end="", file=sys.stderr, flush=True)
    if process.returncode:
        if absent_ok and "did not match any packages" in process.stderr:
            return ""
        raise ValueError(f"cargo command failed with exit {process.returncode}")
    return process.stdout


def count_package(name: str, tree: str) -> int:
    """Count the lines of a cargo-tree --prefix none output that name this package."""
    return len(re.findall(r"^" + re.escape(name) + r" v", tree, flags=re.MULTILINE))


def check_script_js_closure() -> None:
    """Fail when script-js, with every feature, depends on a crate it must not have."""
    for dependency in SCRIPT_JS_FORBIDDEN:
        inverted = cargo("tree", "--locked", "-p", "script-js", "--all-features", "-e", "normal,build", "--prefix", "depth", "--no-dedupe", "--color", "never", "-i", dependency, absent_ok=True)
        paths = inverse_paths(inverted)
        if paths:
            raise ValueError(f"script-js: disallowed {dependency} origin: {' <- '.join(paths[0])}")
        print(json.dumps({"package": "script-js", "dependency": dependency, "inverse_paths": paths}), flush=True)


def main(compositions: list[str]) -> int:
    # These names come from Cargo, so a future workspace crate is covered too.
    metadata = json.loads(cargo("metadata", "--locked", "--no-deps", "--format-version", "1"))
    members = set(metadata["workspace_members"])
    workspace = {package["name"] for package in metadata["packages"] if package["id"] in members}
    if not set(PRODUCTS).issubset(workspace):
        raise ValueError("native product is missing from Cargo workspace metadata")
    check_script_js_closure()
    for composition in compositions:
        features, surfaces = COMPOSITIONS[composition]
        for product in PRODUCTS:
            required, forbidden = rules(product, surfaces)
            normal = cargo("tree", "--locked", "-p", product, *features, "-e", "normal,build", "--prefix", "none", "--color", "never")
            if not normal.strip():
                raise ValueError(f"{composition} {product}: empty dependency tree")
            counts = {name: count_package(name, normal) for name in (*required, *forbidden)}
            for name in required:
                if not counts[name]:
                    raise ValueError(f"{composition} {product}: {name} is missing from the dependency tree")
            origins: dict[str, list[tuple[str, ...]]] = {}
            for dependency in forbidden:
                inverted = cargo("tree", "--locked", "-p", product, *features, "-e", "normal,build", "--prefix", "depth", "--no-dedupe", "--color", "never", "-i", dependency, absent_ok=True)
                paths = check_origin(product, dependency, inverted, workspace)
                if bool(counts[dependency]) != bool(paths):
                    raise ValueError(f"{composition} {product}: normal/inverse tree presence differs for {dependency}")
                origins[dependency] = paths
            print(json.dumps({"composition": composition, "product": product, "dependency_counts": counts, "allowed_inverse_paths": origins}), flush=True)
    return 0




if __name__ == "__main__":
    try:
        arguments = sys.argv[1:]
        if len(arguments) == 2 and arguments[0] == "--composition" and arguments[1] in COMPOSITIONS:
            raise SystemExit(main([arguments[1]]))
        if arguments:
            raise ValueError(f"usage: native_dependencies.py [--composition {{{'|'.join(COMPOSITIONS)}}}]")
        raise SystemExit(main(list(COMPOSITIONS)))
    except (KeyError, OSError, ValueError, json.JSONDecodeError) as error:
        print(f"native dependency check: {error}", file=sys.stderr)
        raise SystemExit(1) from error
