#!/usr/bin/env python3
"""Generate the local game data and navigation payloads used by product builds."""

import argparse
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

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


def build_local_data(repo_root, environment, *, runner=run, windows=None):
    if environment.get("BOT_NAV_BUILD") == "skip":
        return
    root, target_dir, game_data_dir, nav_root, projection, bun = resolve_roots(
        repo_root, environment
    )
    revisions = selected_revisions(environment)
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


def main(argv=None):
    argparse.ArgumentParser(description=__doc__).parse_args(argv)
    repo_root = Path(__file__).resolve().parents[2]
    build_local_data(repo_root, os.environ.copy())


if __name__ == "__main__":
    main()