"""Branch trees: fresh clones, pruning, nav bootstrap and the build frontends.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def fresh_tree(branch: str, build_log: Path) -> tuple[Path, str, str]:
    """Fetch the branch tip into the bare mirrors and clone it into the tree.

    The tree holds exactly that commit and the pinned submodule commits.
    Last night's tree is removed and the clone is made again at the same
    stable path (`trees/<branch>`), so no stale file can survive and Cargo
    sees the same package paths every night and overwrites its artefacts
    instead of adding a new set per source path. Only the mirrors and the
    one tree per branch persist between nights.
    """
    env = run_nightly.git_env()
    mirrors = run_nightly.ROOT / "mirror"
    root_mirror = mirrors / "274bot.git"
    run_nightly.mirror_fetch(run_nightly.REPO_URL, root_mirror, [f"+refs/heads/{branch}:refs/heads/{branch}"], build_log)
    full = run_nightly.run(run_nightly.git_cmd("-C", str(root_mirror), "rev-parse", f"refs/heads/{branch}^{{commit}}")).stdout.strip()
    tree = run_nightly.tree_path(branch)
    tree.parent.mkdir(parents=True, exist_ok=True)
    run_nightly.rmtree(tree)
    run_nightly.run(run_nightly.git_cmd("clone", "-q", "--no-checkout", str(root_mirror), str(tree)), env=env, log_to=build_log)
    git = run_nightly.git_cmd("-C", str(tree))
    run_nightly.run(git + ["checkout", "-q", "--detach", full], env=env, log_to=build_log)
    modules = run_nightly.run(git + ["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.url$"],
                  check=False).stdout.splitlines()
    for line in modules:
        _sync_submodule(git, mirrors, tree, full, line, env=env, build_log=build_log)
    unset = [line for line in run_nightly.run(git + ["submodule", "status", "--recursive"]).stdout.splitlines()
             if line.startswith("-")]
    if unset:
        raise RuntimeError(f"uninitialised nested submodules: {unset}")
    if run_nightly.run(git + ["rev-parse", "HEAD"]).stdout.strip() != full:
        raise RuntimeError("tree HEAD is not the fetched commit")
    return tree, full, full[:9]


def _sync_submodule(git: list, mirrors: Path, tree: Path, full: str, line: str, *, env: dict,
                    build_log: Path) -> None:
    """Mirror and check out one submodule at its pinned commit."""
    key, _, url = line.partition(" ")
    name = key[len("submodule."):-len(".url")]
    path = run_nightly.run(git + ["config", "-f", ".gitmodules", f"submodule.{name}.path"]).stdout.strip()
    pinned = run_nightly.run(git + ["ls-tree", full, path]).stdout.split()[2]
    sub_mirror = mirrors / f"{run_nightly.slug(name)}.git"
    if not (sub_mirror / "HEAD").exists() or not run_nightly.has_commit(sub_mirror, pinned):
        run_nightly.mirror_fetch(url, sub_mirror, ["+refs/heads/*:refs/heads/*"], build_log)
    if not run_nightly.has_commit(sub_mirror, pinned):
        run_nightly.mirror_fetch(url, sub_mirror, [pinned], build_log)
    run_nightly.run(git + ["submodule", "init", "--", path], env=env, log_to=build_log)
    run_nightly.run(git + ["config", f"submodule.{name}.url", str(sub_mirror)], env=env, log_to=build_log)
    run_nightly.run(run_nightly.git_cmd("-c", "protocol.file.allow=always", "-C", str(tree), "submodule", "update",
                                        "--force", "--", path), env=env, log_to=build_log)
    got = run_nightly.run(run_nightly.git_cmd("-C", str(tree / path), "rev-parse", "HEAD")).stdout.strip()
    if got != pinned:
        raise RuntimeError(f"submodule {path}: HEAD {got} is not the pinned {pinned}")


def prune_trees(branches: list[str]) -> None:
    """Remove every tree that is not a branch's stable tree path.

    This removes the per-commit trees (`trees/<branch>-<commit>-<stamp>`) the
    old fresh-tree scheme left behind, and the stable tree of a branch that
    is no longer tested. A removed tree is cloned again on its next night.
    """
    keep = {run_nightly.slug(branch) for branch in branches}
    trees = run_nightly.ROOT / "trees"
    for entry in trees.iterdir() if trees.is_dir() else []:
        if entry.is_dir() and entry.name not in keep:
            run_nightly.rmtree(entry)
            run_nightly.log(f"removed tree {entry.name} (not a branch's stable tree path)")


def build_env(target: Path, **extra: str) -> dict:
    # host-play's build script bakes the bundled navigation from the engine's content
    # and a decoded client-cache snapshot (BOT_NAV_SNAPSHOT_ROOT). The bake
    # defaults to revision 289; name the revision only for the other lane, so
    # the 289 build environment stays exactly what it was.
    # Keep persistent sccache writes outside the disposable build HOME.
    env = dict(run_nightly.os.environ, CARGO_TARGET_DIR=str(target), ENGINE_DIR=str(run_nightly.ENGINE_PRISTINE / "engine"),
               BOT_NAV_SNAPSHOT_ROOT=str(run_nightly.NAV_SNAPSHOT), SCCACHE_DIR=str(run_nightly.ROOT / "sccache"), **extra)
    if run_nightly.REVISION != "289":
        env["BOT_NAV_REVISION"] = run_nightly.REVISION
    return env


def frontend_packages() -> list[str]:
    return ["tui", "panel"] if "panel" in run_nightly.STEPS else ["tui"]


def cargo_frontends(tree: Path, env: dict, build_log: Path, pkgs: list[str],
                    timeout: float | None) -> dict[str, str]:
    """Build each frontend package's cell binary and return its name per package."""
    builds = run_nightly.frontend_builds(tree, pkgs)
    cmd = ["cargo", "build", "--locked", "--release"]
    features = [f"{pkg}/{feature}" for pkg in pkgs for feature in builds[pkg][1]]
    if run_nightly.LOCKSTEP_ENGINE is not None:
        features.extend(f"{pkg}/lockstep" for pkg in pkgs if "lockstep" not in builds[pkg][1])
    if features:
        cmd += ["--features", ",".join(features)]
    for pkg in pkgs:
        cmd += ["-p", pkg, "--bin", builds[pkg][0]]
        if run_nightly.LOCKSTEP_ENGINE is not None and pkg == "panel" and builds[pkg][0] != "panel-play":
            cmd += ["--bin", "panel-play"]
    run_nightly.run(cmd, cwd=tree, env=env, log_to=build_log, timeout=timeout)
    return {pkg: builds[pkg][0] for pkg in pkgs}


def snapshot_ready() -> bool:
    return any(run_nightly.NAV_SNAPSHOT.glob("*/versionlist"))


def configured_input_unavailable() -> str | None:
    host_reason = run_nightly.os.environ.get("NIGHTLY_INPUT_UNAVAILABLE")
    if host_reason:
        return host_reason
    missing = []
    if run_nightly.os.environ.get("NIGHTLY_NAV_SNAPSHOT") and not run_nightly.snapshot_ready():
        missing.append(f"missing configured input NIGHTLY_NAV_SNAPSHOT: {run_nightly.NAV_SNAPSHOT} "
                       "(no decoded versionlist)")
    inputs = [
        ("NIGHTLY_FROZEN_CATALOG", "directory"),
        ("NIGHTLY_CATALOGS_ROOT", "directory"),
        ("NIGHTLY_MULTIWAY_CSV", "file"),
    ]
    for setting, kind in inputs:
        value = run_nightly.os.environ.get(setting)
        if value:
            path = run_nightly.Path(value)
            if not (path.is_dir() if kind == "directory" else path.is_file()):
                missing.append(f"missing configured input {setting}: {path} (expected {kind})")
    if run_nightly.os.environ.get("NIGHTLY_NAV_FIXTURE"):
        for path in (run_nightly.NAV_FIXTURE, run_nightly.NAV_FIXTURE.with_suffix(".navflags")):
            if not path.is_file():
                missing.append(f"missing configured input NIGHTLY_NAV_FIXTURE: {path} (expected file)")
    return "; ".join(missing) or None


def bootstrap_nav_snapshot(tree: Path, run_dir: Path, build_log: Path, timeout: float | None) -> None:
    """Create the decoded client-cache snapshot the navigation bake reads.

    The snapshot is what the client itself decodes from the engine's cache on
    first login. Build the tui cell binary without bundled navigation, let one
    cell log in against a fresh engine, and keep the snapshot it decoded.
    """
    run_nightly.log("nav snapshot missing or stale: bootstrapping it from a navigation-free build")
    skip_target = run_nightly.ROOT / "target" / "navskip"
    tui_bin = run_nightly.cargo_frontends(tree, run_nightly.build_env(skip_target, BOT_NAV_BUILD="skip"),
                                          build_log, ["tui"], timeout)["tui"]
    work = run_nightly.ROOT / "work" / "nav-snapshot"
    run_nightly.rmtree(work)
    home, tmp = work / "home", work / "tmp"
    home.mkdir(parents=True)
    tmp.mkdir(parents=True)
    ok, detail = run_nightly.engine_start(run_dir)
    if not ok:
        raise RuntimeError(f"nav snapshot bootstrap: engine unavailable: {detail}")
    try:
        run_nightly.run_tui(run_nightly.isolated_command(run_nightly.tui_cmd(skip_target / "release" / f"{tui_bin}{run_nightly.EXE}", "walk")),
                run_nightly.cell_env(home, tmp, work / "evidence", "walk", run_nightly.NAME_PREFIX), work, work / "stderr.log", 600)
    finally:
        run_nightly.engine_stop(None)
    decoded = [path.parent for path in
               (home / ".274bot" / run_nightly.UNPACK_DIR).glob(f"revision-{run_nightly.REVISION}/*/*/*/versionlist")]
    if not decoded:
        raise RuntimeError("nav snapshot bootstrap: the client decoded no snapshot; "
                           f"see {work / 'stderr.log'}")
    staging = run_nightly.NAV_SNAPSHOT.with_name(run_nightly.NAV_SNAPSHOT.name + ".new")
    run_nightly.rmtree(staging)
    staging.mkdir(parents=True)
    for path in decoded:
        run_nightly.shutil.copytree(path, staging / path.name)
    run_nightly.rmtree(run_nightly.NAV_SNAPSHOT)
    staging.rename(run_nightly.NAV_SNAPSHOT)
    run_nightly.rmtree(work)
    run_nightly.log(f"nav snapshot ready: {[path.name for path in decoded]}")


def apply_274_inventory_overlay(tree: Path) -> None:
    """Use the pinned-content inventory for the revision-274 nav bake.

    The tested branch's manifest includes a test-only script absent from the
    pinned 274 content commit. Keep the lane-specific correction in the runner
    checkout and overlay it only on revision-274 build trees.
    """
    if run_nightly.REVISION != "274":
        return
    target = tree / "crates" / "nav-planner" / "src" / "required-content-274.tsv"
    if not run_nightly.NAV_274_REQUIRED_CONTENT.is_file():
        raise RuntimeError(f"revision-274 nav inventory missing: {run_nightly.NAV_274_REQUIRED_CONTENT}")
    if not target.is_file():
        raise RuntimeError(f"tested tree's revision-274 nav inventory missing: {target}")
    if run_nightly.NAV_274_REQUIRED_CONTENT.read_bytes() != target.read_bytes():
        run_nightly.shutil.copyfile(run_nightly.NAV_274_REQUIRED_CONTENT, target)
        run_nightly.log("274: applied pinned-content nav inventory overlay")
    else:
        run_nightly.log("274: pinned-content nav inventory overlay already current")
