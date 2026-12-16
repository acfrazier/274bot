"""Local game data: caches, purged-data restore and build preparation.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
LOCAL_DATA_OUTPUTS = (
    run_nightly.Path("crates/api/data/game-data"),
    run_nightly.Path("target/local-data"),
    run_nightly.Path("tools/game-data/gather-sites-hidden.json"),
)
LOCAL_DATA_REQUIRED_OUTPUTS = (
    run_nightly.Path("crates/api/data/game-data/274.json"),
    run_nightly.Path("crates/api/data/game-data/289.json"),
    run_nightly.Path("crates/api/data/game-data/274/debug.json"),
    run_nightly.Path("crates/api/data/game-data/289/debug.json"),
    run_nightly.Path("crates/api/data/game-data/274/quests.json"),
    run_nightly.Path("crates/api/data/game-data/289/quests.json"),
    run_nightly.Path("crates/api/data/game-data/274/gathering.json"),
    run_nightly.Path("crates/api/data/game-data/289/gathering.json"),
    run_nightly.Path("crates/api/data/game-data/274/bank_npcs.json"),
    run_nightly.Path("crates/api/data/game-data/289/bank_npcs.json"),
    run_nightly.Path("crates/api/data/game-data/289/prereq_steps.json"),
    run_nightly.Path("crates/api/data/game-data/289/recipes.json"),
    run_nightly.Path("crates/api/data/game-data/bank-catalog.json"),
    run_nightly.Path("crates/api/data/game-data/cook-catalog.json"),
    run_nightly.Path("crates/api/data/game-data/gather-catalog.json"),
    run_nightly.Path("target/local-data/prereq-crossings-289.json"),
    run_nightly.Path("tools/game-data/gather-sites-hidden.json"),
) + tuple(
    run_nightly.Path(f"target/local-data/nav/{revision}/{name}")
    for revision in ("274", "289")
    for name in ("274bot.navpack", "274bot.navflags")
)


def local_data_environment(tree: Path, target: Path) -> dict[str, str]:
    """Bind each generator revision only to its exact staged or configured inputs."""
    environment = run_nightly.os.environ.copy()
    environment.pop("BOT_NAV_BUILD", None)
    environment.pop("GAME_DATA_289_PREREQ_CROSSINGS", None)
    environment["CARGO_TARGET_DIR"] = str(target)
    if run_nightly.tree_build_uses_catalog(tree):
        environment["RS2B0T"] = str(run_nightly.CATALOG)
    else:
        environment.pop("RS2B0T", None)
    for revision in ("274", "289"):
        engine_setting = f"NIGHTLY_GAME_DATA_{revision}_ENGINE"
        content_setting = f"NIGHTLY_GAME_DATA_{revision}_CONTENT"
        engine_value = environment.get(engine_setting)
        content_value = environment.get(content_setting)
        if revision == run_nightly.REVISION:
            engine_value = engine_value or str(run_nightly.ENGINE_PRISTINE / "engine")
            content_value = content_value or str(run_nightly.ENGINE_PRISTINE / "content")
        missing = [
            name for name, value in ((engine_setting, engine_value), (content_setting, content_value))
            if not value
        ]
        if missing:
            generator_names = [name.replace("NIGHTLY_", "") for name in missing]
            raise RuntimeError(
                f"missing local-data input {', '.join(generator_names)}: this revision-{run_nightly.REVISION} "
                f"nightly stages only its revision at {run_nightly.ENGINE_PRISTINE}; stage the exact "
                f"revision-{revision} engine and content roots on this host and set "
                f"{engine_setting} and {content_setting}"
            )
        for kind, value, setting in (
            ("ENGINE", engine_value, engine_setting),
            ("CONTENT", content_value, content_setting),
        ):
            path = run_nightly.Path(value).expanduser()
            if not path.is_dir():
                raise RuntimeError(
                    f"missing local-data input GAME_DATA_{revision}_{kind}: {path}; "
                    f"set {setting} to the exact revision-{revision} {kind.lower()} root"
                )
            environment[f"GAME_DATA_{revision}_{kind}"] = str(path.resolve())
    return environment


def local_data_identity(tree: Path, environment: dict[str, str]) -> str:
    """Fingerprint generator code, both exact input revisions, and the catalog a catalog-reading tree's generator still consumes."""
    identity = {
        "schema": 1,
        "revisions": {
            revision: {
                kind.lower(): run_nightly._tree_sha256(
                    run_nightly.Path(environment[f"GAME_DATA_{revision}_{kind}"]),
                    excluded=("data/players",),
                )
                for kind in ("ENGINE", "CONTENT")
            }
            for revision in ("274", "289")
        },
        "generator_sources": {
            "tools/local-data": run_nightly._tree_sha256(tree / "tools/local-data"),
            "tools/game-data": run_nightly._tree_sha256(
                tree / "tools/game-data", excluded=("gather-sites-hidden.json",)
            ),
            "crates": run_nightly._tree_sha256(
                tree / "crates", excluded=("api/data/game-data", "api/data/shops")
            ),
            "Cargo.toml": run_nightly._tree_sha256(tree / "Cargo.toml"),
            "Cargo.lock": run_nightly._tree_sha256(tree / "Cargo.lock"),
            "rust-toolchain.toml": run_nightly._tree_sha256(tree / "rust-toolchain.toml"),
            ".cargo": run_nightly._tree_sha256(tree / ".cargo"),
        },
    }
    if (tree / "vendor/fr-client-rust").exists():
        identity["generator_sources"]["vendor/fr-client-rust"] = run_nightly._tree_sha256(
            tree / "vendor/fr-client-rust"
        )
    if "RS2B0T" in environment:
        identity["catalog"] = run_nightly._tree_sha256(run_nightly.Path(environment["RS2B0T"]))
    encoded = run_nightly.json.dumps(identity, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return run_nightly.hashlib.sha256(encoded).hexdigest()


def _local_data_output_hashes(output_root: Path) -> dict[str, str] | None:
    hashes = {}
    for relative in run_nightly.LOCAL_DATA_OUTPUTS:
        path = output_root / relative
        if not path.exists() and not path.is_symlink():
            return None
        hashes[relative.as_posix()] = run_nightly._tree_sha256(path)
    return hashes


def _restore_local_data_cache(entry: Path, tree: Path, identity: str) -> bool:
    try:
        manifest = run_nightly.json.loads((entry / "manifest.json").read_text(encoding="utf-8"))
        if not _cache_outputs_match(entry, manifest, identity):
            return False
    except (OSError, ValueError, RuntimeError, TypeError):
        return False
    output_root = entry / "outputs"

    for relative in run_nightly.LOCAL_DATA_OUTPUTS:
        destination = tree / relative
        if destination.exists() or destination.is_symlink():
            run_nightly.rmtree(destination)
        source = output_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            run_nightly.shutil.copytree(source, destination)
        else:
            run_nightly.shutil.copy2(source, destination)
    return True


def _cache_outputs_match(entry: Path, manifest, identity: str) -> bool:
    """Whether the cache manifest matches the identity and every output hash."""
    if not isinstance(manifest, dict) or manifest.get("identity") != identity:
        return False
    outputs = manifest.get("outputs")
    if not isinstance(outputs, dict) or set(outputs) != {path.as_posix() for path in run_nightly.LOCAL_DATA_OUTPUTS}:
        return False
    output_root = entry / "outputs"
    for relative in run_nightly.LOCAL_DATA_OUTPUTS:
        if run_nightly._tree_sha256(output_root / relative) != outputs[relative.as_posix()]:
            return False
    return True


def _store_local_data_cache(entry: Path, tree: Path, identity: str) -> None:
    output_hashes = run_nightly._local_data_output_hashes(tree)
    if output_hashes is None:
        raise RuntimeError("local-data generator omitted a cache output")
    for relative in run_nightly.LOCAL_DATA_REQUIRED_OUTPUTS:
        if not (tree / relative).is_file():
            raise RuntimeError(f"local-data generator omitted required output: {tree / relative}")

    entry.parent.mkdir(parents=True, exist_ok=True)
    staging = run_nightly.Path(run_nightly.tempfile.mkdtemp(prefix=f".{identity}.", dir=entry.parent))
    try:
        _stage_cache_outputs(staging, tree, output_hashes, identity)
        if entry.exists() or entry.is_symlink():
            run_nightly.rmtree(entry)
        run_nightly.os.replace(staging, entry)
    finally:
        if staging.exists() or staging.is_symlink():
            run_nightly.rmtree(staging)


def _stage_cache_outputs(staging: Path, tree: Path, output_hashes: dict, identity: str) -> None:
    """Copy the tree's outputs into staging and write the cache manifest."""
    output_root = staging / "outputs"
    for relative in run_nightly.LOCAL_DATA_OUTPUTS:
        source = tree / relative
        destination = output_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            run_nightly.shutil.copytree(source, destination)
        else:
            run_nightly.shutil.copy2(source, destination)
    (staging / "manifest.json").write_text(
        run_nightly.json.dumps({"identity": identity, "outputs": output_hashes}, sort_keys=True) + "\n",
        encoding="utf-8",
    )


def _build_log_tail(build_log: Path) -> str:
    try:
        lines = build_log.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return ""
    return "\n".join(lines[-30:])[-4000:]


def _append_build_log(build_log: Path, text: str) -> None:
    with build_log.open("a", encoding="utf-8") as output:
        output.write(text.rstrip() + "\n")


def restore_purged_game_data(tree: Path, purged_data_dir: Path | None = None) -> str:
    """Restore the verified original API data for one rewritten pre-ADR commit."""
    purged_data_dir = purged_data_dir or run_nightly.PURGED_DATA_DIR
    head = run_nightly.run(run_nightly.git_cmd("-C", str(tree), "rev-parse", "HEAD")).stdout.strip()
    digests = _purged_digests(purged_data_dir, head)
    selected, archive_path = _select_purged_archive(tree, purged_data_dir, digests, head)
    _extract_purged_bundle(archive_path, tree)
    return selected


def _purged_digests(purged_data_dir: Path, head: str) -> dict[str, str]:
    """Read the purged-data manifest and build the commit→sha256 map."""
    manifest_path = purged_data_dir / "manifest.tsv"
    readme_path = purged_data_dir / "README.md"
    try:
        rows = manifest_path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise RuntimeError(
            f"pre-ADR-0019 data for commit {head} is unavailable: cannot read {manifest_path}; "
            f"see {readme_path}"
        ) from error
    if not rows:
        raise RuntimeError(
            f"no purged-data archive matches tree commit {head}; see {readme_path}"
        )
    columns = rows[0].split("\t")
    try:
        commit_column, digest_column = columns.index("new"), columns.index("sha256")
    except ValueError as error:
        raise RuntimeError(f"invalid purged-data manifest {manifest_path}; see {readme_path}") from error
    digests: dict[str, str] = {}
    for line_number, line in enumerate(rows[1:], 2):
        if not line:
            continue
        values = line.split("\t")
        if len(values) <= max(commit_column, digest_column):
            raise RuntimeError(f"invalid purged-data manifest row {line_number}: {manifest_path}")
        commit_value, digest_value = values[commit_column], values[digest_column]
        if not run_nightly.re.fullmatch(r"[0-9a-f]{40}", commit_value) or not run_nightly.re.fullmatch(r"[0-9a-f]{64}", digest_value):
            raise RuntimeError(f"invalid purged-data manifest row {line_number}: {manifest_path}")
        digests[commit_value] = digest_value
    return digests


def _select_purged_archive(tree: Path, purged_data_dir: Path, digests: dict, head: str) -> tuple[str, Path]:
    """Pick the newest ancestor with a purged archive and verify the archive file and its SHA-256."""
    readme_path = purged_data_dir / "README.md"
    ancestors = run_nightly.run(run_nightly.git_cmd("-C", str(tree), "rev-list", "HEAD")).stdout.splitlines()
    selected = next((commit_value for commit_value in ancestors if commit_value in digests), None)
    if selected is None:
        raise RuntimeError(
            f"no purged-data archive matches tree commit {head} or any ancestor; "
            f"see {readme_path}"
        )
    archive_path = purged_data_dir / f"{selected}.tar"
    if not archive_path.is_file() or archive_path.is_symlink():
        raise RuntimeError(
            f"purged-data archive for commit {selected} is missing: {archive_path}; "
            f"see {readme_path}"
        )
    actual_digest = run_nightly.sha256(archive_path)
    expected_digest = digests[selected]
    if actual_digest != expected_digest:
        raise RuntimeError(
            f"purged-data archive SHA-256 mismatch for commit {selected}: "
            f"expected {expected_digest}, got {actual_digest}"
        )
    return selected, archive_path


def _extract_purged_bundle(archive_path: Path, tree: Path) -> None:
    """Validate and extract the purged-data tar into the tree's crates/api/data."""
    with run_nightly.tarfile.open(str(archive_path), mode="r:") as bundle:
        members = bundle.getmembers()
        _validate_purged_members(members)
        _check_purged_dest_parents(tree)
        data_root = tree / "crates" / "api" / "data"
        if data_root.exists() or data_root.is_symlink():
            run_nightly.rmtree(data_root)
        for member in members:
            _write_purged_member(bundle, member, tree)


def _validate_purged_members(members: list) -> None:
    """Reject unsafe, duplicate, or unsupported tar members before extraction."""
    seen: set[str] = set()
    for member in members:
        relative = run_nightly.PurePosixPath(member.name)
        allowed_parent = relative.parts in (("crates",), ("crates", "api"))
        if (relative.is_absolute() or not relative.parts or ".." in relative.parts
                or "\\" in member.name
                or (not allowed_parent and relative.parts[:3] != ("crates", "api", "data"))
                or (allowed_parent and not member.isdir())):
            raise RuntimeError(f"unsafe purged-data archive member: {member.name!r}")
        canonical = relative.as_posix()
        if canonical in seen:
            raise RuntimeError(f"duplicate purged-data archive member: {member.name!r}")
        seen.add(canonical)
        if not (member.isdir() or member.isfile()):
            raise RuntimeError(f"unsupported purged-data archive member: {member.name!r}")


def _check_purged_dest_parents(tree: Path) -> None:
    """Reject a symlinked or non-directory crates/api destination parent."""
    for parent in (tree / "crates", tree / "crates" / "api"):
        if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
            raise RuntimeError(f"unsafe destination parent for purged game data: {parent}")


def _write_purged_member(bundle, member, tree: Path) -> None:
    """Extract one tar member into the tree, preserving directories and file modes."""
    relative = run_nightly.PurePosixPath(member.name)
    destination = tree.joinpath(*relative.parts)
    if member.isdir():
        destination.mkdir(parents=True, exist_ok=True)
        return
    destination.parent.mkdir(parents=True, exist_ok=True)
    source = bundle.extractfile(member)
    if source is None:
        raise RuntimeError(f"purged-data archive member has no data: {member.name}")
    with source, destination.open("wb") as output:
        run_nightly.shutil.copyfileobj(source, output, length=1 << 20)
    run_nightly.os.chmod(destination, member.mode & 0o777)


def prepare_build_data(tree: Path, target: Path, build_log: Path,
                       timeout: float | None = None) -> None:
    """Generate post-ADR data once per input identity or restore a legacy archive."""
    if not (tree / "tools/local-data/build.py").is_file():
        commit = run_nightly.restore_purged_game_data(tree)
        message = f"restored pre-ADR-0019 data for commit {commit} from {run_nightly.PURGED_DATA_DIR}"
        run_nightly._append_build_log(build_log, message)
        run_nightly.log(message)
        return

    environment = run_nightly.local_data_environment(tree, target)
    identity = run_nightly.local_data_identity(tree, environment)
    cache_root = run_nightly.ROOT / "local-data-cache"
    entry = cache_root / identity
    if run_nightly._restore_local_data_cache(entry, tree, identity):
        try:
            run_nightly.os.utime(entry, None)
        except OSError:
            pass
        message = f"local-data cache hit: {identity}"
        run_nightly._append_build_log(build_log, message)
        run_nightly.log(message)
        return

    message = f"local-data cache miss: {identity}; generating for exact revision inputs"
    run_nightly._append_build_log(build_log, message)
    run_nightly.log(message)
    try:
        run_nightly.run([run_nightly.sys.executable, "tools/local-data/build.py"], cwd=tree, env=environment,
            log_to=build_log, timeout=timeout)
    except run_nightly.subprocess.CalledProcessError as error:
        detail = run_nightly._build_log_tail(build_log) or str(error)
        raise RuntimeError(f"local-data generation failed (exit {error.returncode}):\n{detail}") from error
    run_nightly._store_local_data_cache(entry, tree, identity)


def prepare_nightly_data(tree: Path, target: Path, build_log: Path,
                         timeout: float | None = None) -> None:
    """Apply lane-specific inputs and prepare the tree's game data."""
    run_nightly.apply_274_inventory_overlay(tree)
    try:
        run_nightly.prepare_build_data(tree, target, build_log, timeout)
    except run_nightly.subprocess.TimeoutExpired:
        raise
    except (OSError, RuntimeError) as error:
        message = f"local-data preparation failed: {error}"
        run_nightly._append_build_log(build_log, message)
        raise RuntimeError(message) from error


def build(tree: Path, target: Path, run_dir: Path, build_log: Path, *,
          data_prepared: bool = False) -> dict[str, Path]:
    deadline = run_nightly.step_deadline("build", run_nightly.time.monotonic())
    remaining = lambda: max(60.0, deadline - run_nightly.time.monotonic())  # noqa: E731
    if not data_prepared:
        run_nightly.prepare_nightly_data(tree, target, build_log, remaining())
    pkgs = run_nightly.frontend_packages()
    if not run_nightly.snapshot_ready():
        if run_nightly.os.environ.get("NIGHTLY_NAV_SNAPSHOT"):
            raise RuntimeError(f"missing configured input NIGHTLY_NAV_SNAPSHOT: {run_nightly.NAV_SNAPSHOT} "
                               "(no decoded versionlist)")
        run_nightly.bootstrap_nav_snapshot(tree, run_dir, build_log, remaining())
    try:
        bins = run_nightly.cargo_frontends(tree, run_nightly.build_env(target), build_log, pkgs, remaining())
    except run_nightly.subprocess.CalledProcessError:
        # A changed engine cache invalidates the snapshot; refresh it once and retry.
        if (run_nightly.os.environ.get("NIGHTLY_NAV_SNAPSHOT")
                or "decoded navigation cache" not in run_nightly.rtext(build_log)[-20000:]):
            raise
        run_nightly.bootstrap_nav_snapshot(tree, run_dir, build_log, remaining())
        bins = run_nightly.cargo_frontends(tree, run_nightly.build_env(target), build_log, pkgs, remaining())
    return {pkg: target / "release" / f"{name}{run_nightly.EXE}" for pkg, name in bins.items()}
