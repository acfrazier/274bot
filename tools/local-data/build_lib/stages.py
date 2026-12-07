"""Stage helpers for the local-data bootstrap: generate, bake, export, stage two."""

from __future__ import annotations

import sys
from pathlib import Path
from typing import NamedTuple

REVISIONS = ("274", "289")
NAV_NAMES = (
    "274bot.navpack",
    "274bot.navflags",
)
CLEAN_SUFFIXES = ("navreach", "navcanlight", "navpois")


class Roots(NamedTuple):
    """Resolved paths and the bun command for one bootstrap run."""

    root: Path
    target_dir: Path
    game_data_dir: Path
    nav_root: Path
    projection: Path
    bun: str


def resolve_roots(repo_root, environment) -> Roots:
    """Resolve workspace root, target dir, game data, nav root, projection, bun."""
    root = Path(repo_root).resolve()
    target_dir = Path(environment.get("CARGO_TARGET_DIR") or root / "target")
    if not target_dir.is_absolute():
        target_dir = root / target_dir
    game_data_dir = root / "crates/api/data/game-data"
    nav_root = root / "target/local-data/nav"
    projection = root / "target/local-data/prereq-crossings-289.json"
    bun = environment.get("BUN_EXECUTABLE", "bun")
    return Roots(root, target_dir, game_data_dir, nav_root, projection, bun)


def _env_truthy(environment, name):
    """Whether an environment variable is set to a truthy value."""
    value = environment.get(name)
    return bool(value) and value.strip().lower() in ("1", "true", "yes")


def selected_revisions(environment, *, stderr=None):
    """REVISIONS plus 377 only when both 377 roots are provided and complete.

    When both 377 variables are set but the engine root lacks
    ``data/pack/server/obj.dat``, revision 377 is skipped with a notice so
    the 274+289 build still runs; ``BOT_REQUIRE_377`` keeps 377 selected so
    missing inputs fail loudly instead. Providing only one of the two 377
    variables remains an error.
    """
    has_377_engine = bool(environment.get("GAME_DATA_377_ENGINE"))
    has_377_content = bool(environment.get("GAME_DATA_377_CONTENT"))
    if has_377_engine != has_377_content:
        raise ValueError(
            "GAME_DATA_377_ENGINE and GAME_DATA_377_CONTENT must be provided together"
        )
    if not has_377_engine:
        return REVISIONS
    engine = Path(environment["GAME_DATA_377_ENGINE"]).expanduser()
    if (engine / "data/pack/server/obj.dat").is_file() or _env_truthy(
        environment, "BOT_REQUIRE_377"
    ):
        return REVISIONS + ("377",)
    stream = stderr if stderr is not None else sys.stderr
    print(
        f"local-data: skipping revision 377 (missing data/pack/server/obj.dat "
        f"under {engine}); set BOT_REQUIRE_377=1 to fail",
        file=stream,
    )
    return REVISIONS


def generate_stage1(runner, root, environment, revisions, bun):
    runner([bun, "tools/game-data/generate.ts", "--stage", "1"], cwd=root, env=environment)
    if "377" in revisions:
        runner(
            [bun, "tools/game-data/generate.ts", "--stage", "1", "--revision", "377"],
            cwd=root,
            env=environment,
        )
    runner(
        ["cargo", "build", "--locked", "--release", "-p", "nav-bake"],
        cwd=root,
        env=environment,
    )


def nav_command_for(revision, environment, root, game_data_dir, nav_root, nav_pack):
    engine = Path(environment[f"GAME_DATA_{revision}_ENGINE"])
    content = Path(environment[f"GAME_DATA_{revision}_CONTENT"])
    output_dir = nav_root / revision
    pack = output_dir / "274bot.navpack"
    command = [
        str(nav_pack),
        "--revision",
        revision,
        "--engine",
        str(engine),
        "--content",
        str(content),
        "--cache",
        str(engine / "data/pack/client"),
        "--game-data-dir",
        str(game_data_dir),
        "--out",
        str(pack),
        "--flags-out",
        str(output_dir / "274bot.navflags"),
    ]
    if revision == "377":
        command += [
            "--server-loc-dat",
            str(engine / "data/pack/server/loc.dat"),
        ]
    return output_dir, pack, command


def bake_revision(
    runner, revision, *, environment, root, game_data_dir, nav_root, nav_pack
):
    output_dir, pack, command = nav_command_for(
        revision, environment, root, game_data_dir, nav_root, nav_pack
    )
    output_dir.mkdir(parents=True, exist_ok=True)
    runner(command, cwd=root, env=environment)
    for name in NAV_NAMES:
        path = output_dir / name
        if not path.is_file():
            raise FileNotFoundError(f"nav bake omitted required payload: {path}")
    for ext in CLEAN_SUFFIXES:
        pack.with_suffix(f".{ext}").unlink(missing_ok=True)
    return pack


def export_crossings(runner, root, environment, nav_pack, payloads, projection):
    projection.parent.mkdir(parents=True, exist_ok=True)
    runner(
        [
            str(nav_pack),
            "--export-crossings",
            str(payloads["289"]),
            "--out",
            str(projection),
        ],
        cwd=root,
        env=environment,
    )


def generate_stage2(runner, root, environment, projection):
    stage_two_environment = environment.copy()
    stage_two_environment["GAME_DATA_289_PREREQ_CROSSINGS"] = str(projection)
    runner(
        [bun_name(environment), "tools/game-data/generate.ts", "--stage", "2", "--revision", "289"],
        cwd=root,
        env=stage_two_environment,
    )


def bun_name(environment):
    return environment.get("BUN_EXECUTABLE", "bun")