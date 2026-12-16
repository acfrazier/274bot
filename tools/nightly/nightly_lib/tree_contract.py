"""The tree contract: a tree's own tools/nightly/tree_entry.py, preferred when present.

The host runner asks a tested tree for its cells, data plan, frontend build
facts, cell caps and lane specs through that tree's tree_entry.py. A tree
without tree_entry.py (older releases, synthetic test trees) falls back to the
runner's own legacy readers, so a night is never lost to a missing contract.
But a tree that ships tree_entry.py owns its contract: when that entrypoint is
present and cannot answer cleanly — a non-zero exit, a timeout, invalid JSON, a
``contract`` other than 1, or a malformed payload — the night fails closed with
a ``broken tree contract`` error instead of silently running on the legacy
readers. Every name the tests patch lives on the run_nightly facade; this
module reads them through `run_nightly.` so monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly

TREE_CONTRACT_TIMEOUT_S = 60.0


def tree_entry_path(tree: Path) -> Path:
    """The tree's contract entrypoint; its absence is the legacy signal."""
    return tree / "tools" / "nightly" / "tree_entry.py"


def _run_entry(entry: Path, subcommand: str, tree: Path, args: tuple) -> str:
    """Run tree_entry.py and return its stdout; any failure raises a broken-contract error."""
    cmd = [run_nightly.sys.executable, str(entry), subcommand, "--tree", str(tree), *args]
    try:
        proc = run_nightly.subprocess.run(cmd, capture_output=True, text=True,
                                          encoding="utf-8", errors="replace",
                                          timeout=TREE_CONTRACT_TIMEOUT_S)
    except run_nightly.subprocess.TimeoutExpired:
        raise RuntimeError(f"broken tree contract: {subcommand} timed out after "
                           f"{TREE_CONTRACT_TIMEOUT_S:g} s") from None
    except (OSError, run_nightly.subprocess.SubprocessError) as error:
        raise RuntimeError(f"broken tree contract: {subcommand} could not run: {error}") from None
    if proc.returncode != 0:
        detail = run_nightly._short_line(proc.stderr or proc.stdout)
        raise RuntimeError(f"broken tree contract: {subcommand} exited {proc.returncode}: {detail}")
    return proc.stdout


def _contract(tree: Path, subcommand: str, *args: str) -> dict | None:
    """One tree_entry.py subcommand's JSON.

    None only when there is no contract to honour: no tree, or no
    tree_entry.py on disk (the legacy signal). A tree that ships
    tree_entry.py but cannot answer cleanly fails closed.
    """
    if tree is None:
        return None
    entry = tree_entry_path(tree)
    if not entry.is_file():
        return None
    stdout = _run_entry(entry, subcommand, tree, args)
    try:
        data = run_nightly.json.loads(stdout)
    except ValueError:
        raise RuntimeError(f"broken tree contract: {subcommand} returned invalid JSON") from None
    if not isinstance(data, dict) or data.get("contract") != 1:
        raise RuntimeError(f"broken tree contract: {subcommand} did not declare contract 1")
    return data


def tree_describe(tree: Path) -> dict | None:
    """The tree's describe contract, or None when the tree has no contract file."""
    return _contract(tree, "describe")


def tree_build_uses_catalog(tree: Path) -> bool:
    """Whether the tree's local-data build still reads the rs2b0t catalog.

    True for a legacy tree (no tree_entry.py) and for a contract-v1 tree whose
    describe predates the field; False only when the tree's describe contract
    explicitly declares ``build_uses_catalog: false``. A broken contract fails
    closed like every other tree_entry.py reader.
    """
    describe = _contract(tree, "describe")
    if describe is None:
        return True
    flag = describe.get("build_uses_catalog")
    return flag if isinstance(flag, bool) else True


def tree_cells(tree: Path) -> list[str]:
    """The catalog cell names: the tree contract when present, else the legacy reader."""
    data = _contract(tree, "cells")
    if data is not None:
        cells = data.get("cells")
        if not isinstance(cells, list) or not all(isinstance(name, str) for name in cells):
            raise RuntimeError("broken tree contract: cells must be a list of cell names")
        return cells
    return run_nightly.catalog_cells(tree)


def tree_data_plan(tree: Path, revision: str) -> dict | None:
    """The tree's data-plan contract (required outputs), or None without a contract file."""
    return _contract(tree, "data-plan", "--revision", str(revision))


def tree_lanes(tree: Path) -> list[dict] | None:
    """The tree's canonical lane specs, or None when the tree has no contract file."""
    data = _contract(tree, "lanes")
    if data is None:
        return None
    lanes = data.get("lanes")
    if not isinstance(lanes, list) or not all(isinstance(lane, dict) for lane in lanes):
        raise RuntimeError("broken tree contract: lanes must be a list of lane specs")
    for lane in lanes:
        if (not isinstance(lane.get("name"), str) or not isinstance(lane.get("args"), list)
                or not all(isinstance(arg, str) for arg in lane["args"])):
            raise RuntimeError("broken tree contract: every lane needs a name and a list of string args")
    return lanes


def tree_contract_version(tree: Path) -> int | str | None:
    """1 for a contract tree, "legacy" without a contract file, None with no tree."""
    if tree is None:
        return None
    if tree_entry_path(tree).is_file():
        run_nightly.tree_describe(tree)
        return 1
    return "legacy"


def tree_contract_facts(tree: Path) -> tuple[int | str | None, dict]:
    """The tree's contract version and its declared cell caps ({} without one)."""
    if tree is None:
        return None, {}
    if not tree_entry_path(tree).is_file():
        return "legacy", {}
    describe = run_nightly.tree_describe(tree)
    caps = describe.get("cell_caps_s") if describe else None
    return 1, dict(caps) if isinstance(caps, dict) else {}


def load_tree_contract(st: dict) -> None:
    """Record the tree's contract version and adopt a contract tree's cell caps."""
    st["tree_contract"], run_nightly.TREE_CELL_CAPS_S = run_nightly.tree_contract_facts(st["tree"])


def frontend_builds(tree: Path, pkgs: list[str]) -> dict[str, tuple[str, list[str]]]:
    """Each named frontend package's cell binary and the Cargo features that build it.

    The tree's describe contract names both when it ships one. A tree without
    one runs `<package>-play`, with scenario-luau when its Cargo.toml declares it.
    """
    data = run_nightly.tree_describe(tree)
    builds = {}
    if data is None or not isinstance(data.get("frontends"), dict):
        for pkg in pkgs:
            manifest = tree / "crates" / pkg / "Cargo.toml"
            luau = manifest.is_file() and "scenario-luau =" in run_nightly.rtext(manifest)
            builds[pkg] = (f"{pkg}-play", ["scenario-luau"] if luau else [])
        return builds
    for pkg in pkgs:
        entry = data["frontends"].get(pkg)
        binary = entry.get("bin") if isinstance(entry, dict) else None
        features = entry.get("features", []) if isinstance(entry, dict) else None
        if (not isinstance(binary, str) or not binary or not isinstance(features, list)
                or not all(isinstance(feature, str) for feature in features)):
            raise RuntimeError(f"broken tree contract: describe names no frontend build for {pkg}")
        builds[pkg] = (binary, list(features))
    return builds


def tree_required_outputs(tree: Path, revision: str) -> list[str]:
    """The data-plan's required outputs, tree-relative: contract first, legacy nav pair after."""
    plan = run_nightly.tree_data_plan(tree, revision)
    if plan is not None and isinstance(plan.get("required_outputs"), list):
        return [str(item) for item in plan["required_outputs"]]
    stem = f"target/local-data/nav/{revision}/274bot"
    return [f"{stem}.navpack", f"{stem}.navflags"]
