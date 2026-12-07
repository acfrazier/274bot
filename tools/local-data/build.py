#!/usr/bin/env python3
"""Generate the local game data and navigation payloads used by product builds."""

import argparse
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from build_lib import cache
from build_lib.stages import (
    NAV_NAMES,
    REVISIONS,
    bake_revision,
    export_crossings,
    generate_stage1,
    generate_stage2,
    resolve_roots,
    selected_revisions,
)


def nav_pack_binary(target_dir, *, windows=None):
    if windows is None:
        windows = os.name == "nt"
    return Path(target_dir) / "release" / ("nav-pack.exe" if windows else "nav-pack")


def run(command, *, cwd, env):
    subprocess.run(command, cwd=cwd, env=env, check=True)


def build_local_data(
    repo_root, environment, *, runner=run, windows=None, cache_root=None
):
    """Generate local data, reusing the content-addressed cache when enabled.

    ``cache_root`` None bypasses the cache; otherwise a hit restores the
    cached outputs without invoking the runner, and a miss runs the four
    stages and then stores the outputs under ``cache_root/<key>``.
    """
    if environment.get("BOT_NAV_BUILD") == "skip":
        return
    root, target_dir, game_data_dir, nav_root, projection, bun = resolve_roots(
        repo_root, environment
    )
    revisions = selected_revisions(environment)
    key = None
    if cache_root is not None:
        key = cache.cache_key(root, environment, revisions)
        entry = cache_root / key
        entries = cache.entry_files(entry)
        if entries and cache.restore(root, entry, entries):
            print(f"local-data cache hit: {key[:16]} ({entry})")
            return
    generate_stage1(runner, root, environment, revisions, bun)
    nav_pack = nav_pack_binary(target_dir, windows=windows)
    payloads = {}
    for revision in revisions:
        payloads[revision] = bake_revision(
            runner,
            revision,
            environment=environment,
            root=root,
            game_data_dir=game_data_dir,
            nav_root=nav_root,
            nav_pack=nav_pack,
        )
    export_crossings(runner, root, environment, nav_pack, payloads, projection)
    generate_stage2(runner, root, environment, projection)
    if key is not None:
        entries = cache.collect_outputs(root, revisions)
        if not entries:
            raise RuntimeError("local-data generator omitted every cache output")
        cache_root.mkdir(parents=True, exist_ok=True)
        cache.store(root, cache_root, entries, key, revisions)
        print(f"local-data cache stored: {key[:16]}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--no-cache",
        action="store_true",
        help="bypass the local-data content cache",
    )
    parser.add_argument(
        "--cache-dir",
        metavar="PATH",
        help="cache root directory (default: BOT_LOCAL_DATA_CACHE, else "
        "$XDG_CACHE_HOME/274bot/local-data)",
    )
    args = parser.parse_args(argv)
    repo_root = Path(__file__).resolve().parents[2]
    environment = os.environ.copy()
    cache_root = None
    if not args.no_cache:
        cache_root = cache.cache_root(environment, cli_cache_dir=args.cache_dir)
    build_local_data(repo_root, environment, cache_root=cache_root)


if __name__ == "__main__":
    main()