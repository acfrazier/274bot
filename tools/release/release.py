#!/usr/bin/env python3
"""Build, finalize, and verify source-pinned 274bot release packages.

The controller exports an exact host commit and its client gitlink, records a
SHA-256 receipt for the transported source archive, and dispatches the same
worker to macOS, the Linux builder, or Windows through windows-ssh.py. It does
not tag, push, publish, or create a GitHub release.
"""

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

from release_lib import cli as _cli
from release_lib import staging as _stage
from release_lib import worker_build as _worker
from release_lib.archives import *
from release_lib.catalog import *
from release_lib.catalog_outcomes import *
from release_lib.common import *
from release_lib.constants import *
from release_lib.finalize import *
from release_lib.game_data import *
from release_lib.gitops import *
from release_lib.housekeeping import *
from release_lib.macho import *
from release_lib.macos_env import *
from release_lib.payload import *
from release_lib.staging import *
from release_lib.transport import *
from release_lib.validation import *
from release_lib.verify_assets import *
from release_lib.verify_package import *


def require_clean_checkout(repo, commit, label):
    actual = run_git(repo, "rev-parse", "--verify", "HEAD^{commit}")
    if actual != commit:
        raise ReleaseError(f"{label} checkout HEAD is {actual}, expected {commit}")
    dirty = run_git(repo, "status", "--porcelain=v1", "--untracked-files=all")
    if dirty:
        raise ReleaseError(f"{label} checkout is dirty:\n{dirty}")


def otool_linkage(path):
    # The binary is already known thin arm64 (macho_architecture_
    # violations runs first and fat files never get here); ask otool
    # for that one architecture explicitly, so its output cannot be
    # one slice of several. Locked by a test on these argv lists.
    # `run` resolves through this module, so a patched release.run runs.
    return otool_linkage_output(path, run)


def verify_staged_map_catalogue(base, revision=289):
    """Build and verify one revision's map catalogue (the body lives in
    release_lib.catalog_outcomes's staged_map_catalogue_receipt); `run`
    resolves through this module, so a patched release.run executes it."""
    return staged_map_catalogue_receipt(
        base, revision, Path(__file__).resolve().parents[2], run
    )


def verify_macos_linkage(base):
    """Check every Mach-O in the package (the full rule lives in
    release_lib.macho's macos_package_linkage); `otool_linkage` resolves
    through this module, so a patched release.otool_linkage runs."""
    return macos_package_linkage(base, otool_linkage)


def _prepare_inputs_args(args):
    """The required build arguments and the revision-377 bundle decision."""
    required_args = [
        "work_dir",
        "game_data_274_engine",
        "game_data_274_content",
        "game_data_289_engine",
        "game_data_289_content",
        "rs2b0t",
    ]
    if args.revision == "289":
        required_args.extend(("snapshot_root", "snapshot_version"))
    g377_engine = getattr(args, "game_data_377_engine", None)
    g377_content = getattr(args, "game_data_377_content", None)
    g377_snapshot_root = getattr(args, "snapshot_377_root", None)
    g377_snapshot_version = getattr(args, "snapshot_377_version", None)
    bundle_377 = bool(g377_engine and g377_content)
    if args.revision == "377":
        required_args.extend(("game_data_377_engine", "game_data_377_content"))
    elif bool(g377_engine) != bool(g377_content):
        raise ReleaseError(
            "build requires both --game-data-377-engine and --game-data-377-content together"
        )
    if bundle_377:
        required_args.extend(("snapshot_377_root", "snapshot_377_version"))
    elif g377_snapshot_root or g377_snapshot_version:
        raise ReleaseError(
            "--snapshot-377-root and --snapshot-377-version require "
            "--game-data-377-engine and --game-data-377-content"
        )
    missing = [name for name in required_args if not getattr(args, name, None)]
    if missing:
        raise ReleaseError(
            "build requires "
            + ", ".join("--" + name.replace("_", "-") for name in missing)
        )
    return required_args, g377_snapshot_root, g377_snapshot_version, bundle_377


def _prepared_paths(args, commit):
    """The commit root, the prepared directory, and the four payload paths."""
    commit_root = Path(args.work_dir).resolve() / commit
    prepared = commit_root / "prepared"
    return {
        "commit_root": commit_root,
        "prepared": prepared,
        "source": prepared / "source.tar.gz",
        "inputs": prepared / "inputs.tar.gz",
        "expect": prepared / "expect.json",
        "payload": prepared / "payload.tar.gz",
    }


def _prepare_reuse(paths, verified_record, identity):
    """Return (commit_root, payload, expect) when a prepared payload already
    matches this request, or None when the caller must create one."""
    prepared = paths["prepared"]
    if not prepared.exists():
        return None
    required = (paths["source"], paths["inputs"], paths["expect"], paths["payload"])
    if not all(path.is_file() for path in required):
        raise ReleaseError(
            f"incomplete prepared release: {prepared}; "
            "use build --reset-prepared to recreate it"
        )
    expect = json.loads(paths["expect"].read_text())
    if expect.get("schema") != 3:
        raise ReleaseError(
            f"prepared release {prepared} uses an obsolete schema; "
            "use build --reset-prepared"
        )
    if expect.get("verified_catalog") != verified_record:
        raise ReleaseError(
            "prepared verified catalog differs from current inputs; "
            "use build --reset-prepared"
        )
    for key, value in identity.items():
        if expect.get(key) != value:
            raise ReleaseError(
                f"prepared {key} is {expect.get(key)!r}, requested {value!r}; "
                "use build --reset-prepared"
            )
    for name, record in expect["archives"].items():
        verify_file_record(prepared / name, record, name)
    return paths["commit_root"], paths["payload"], expect


def _game_data_roots(args, bundle_377):
    game_data_roots = {
        "GAME_DATA_274_ENGINE": args.game_data_274_engine,
        "GAME_DATA_274_CONTENT": args.game_data_274_content,
        "GAME_DATA_289_ENGINE": args.game_data_289_engine,
        "GAME_DATA_289_CONTENT": args.game_data_289_content,
    }
    if bundle_377:
        game_data_roots["GAME_DATA_377_ENGINE"] = args.game_data_377_engine
        game_data_roots["GAME_DATA_377_CONTENT"] = args.game_data_377_content
    return game_data_roots


def _prepared_expect(request, source_record, inputs_record):
    args = request["args"]
    expect = {
        "schema": 3,
        "host_commit": request["commit"],
        "client_commit": request["client_commit"],
        "version": request["version"],
        "release": request["release_name"],
        "revision": int(args.revision),
        "features": "default",
        "jobs": args.jobs,
        "verified_catalog": request["verified_catalog"],
        "archives": {
            "source.tar.gz": source_record,
            "inputs.tar.gz": inputs_record,
        },
    }
    if request["bundle_377"]:
        expect["bundle_377"] = True
        expect["snapshot_377_version"] = request["g377_version"]
    return expect


def _write_payload_archive(paths, repo):
    release_tool = Path(repo) / "tools/release/release.py"
    windows_tool = Path(repo) / "tools/release/windows-ssh.py"
    with tarfile.open(paths["payload"], "w:gz") as archive:
        for path in (
            paths["source"],
            paths["inputs"],
            paths["expect"],
            release_tool,
            windows_tool,
        ):
            archive.add(
                path,
                arcname="release.py" if path == release_tool else path.name,
            )


def _prepare_create(repo, client_repo, request):
    """Create the prepared source, inputs, and payload archives for this
    request; refuse the request when creation fails. `request` carries args,
    the commits, version, release name, the 377 bundle decision, and the
    verified catalog with its identity."""
    args = request["args"]
    paths = request["paths"]
    prepared = paths["prepared"]
    prepared.mkdir(parents=True)
    try:
        source_record = create_source_archive(
            repo, client_repo, request["commit"], request["client_commit"],
            paths["source"],
        )
        create_inputs_archive(
            _game_data_roots(args, request["bundle_377"]),
            args.rs2b0t,
            args.snapshot_root,
            args.snapshot_version,
            paths["inputs"],
            verified_catalog=request["verified_catalog"],
            snapshot_377_root=request["g377_root"],
            snapshot_377_version=request["g377_version"],
        )
        verify_catalog_source(args.rs2b0t, request["catalog_identity"])
        inputs_record = {
            "sha256": sha256_file(paths["inputs"]),
            "bytes": paths["inputs"].stat().st_size,
        }
        expect = _prepared_expect(request, source_record, inputs_record)
        write_json(paths["expect"], expect)
        _write_payload_archive(paths, repo)
    except Exception:
        shutil.rmtree(prepared, ignore_errors=True)
        raise
    return paths["commit_root"], paths["payload"], expect


def prepare_payload(args, repo, commit, client_commit, version):
    _required_args, g377_root, g377_version, bundle_377 = _prepare_inputs_args(args)
    require_committed_tools(repo, commit)
    require_clean_checkout(repo, commit, "host")
    client_repo = Path(args.client_root or repo / "vendor/fr-client-rust").resolve()
    if run_git(client_repo, "cat-file", "-t", client_commit) != "commit":
        raise ReleaseError(f"client repository does not contain {client_commit}")
    require_clean_checkout(client_repo, client_commit, "client")
    release_name = release_name_at(repo, commit)
    paths = _prepared_paths(args, commit)
    verified_catalog, catalog_identity = derive_verified_catalog(
        getattr(args, "nightly_summary", None),
        repo,
        args.rs2b0t,
        commit,
        int(args.revision),
        upstream_e2e_path=getattr(args, "upstream_e2e_verdict", None),
    )
    verified_record = verified_catalog_record(verified_catalog, catalog_identity)
    identity = {
        "host_commit": commit,
        "client_commit": client_commit,
        "version": version,
        "release": release_name,
        "revision": int(args.revision),
        "jobs": args.jobs,
    }
    reused = _prepare_reuse(paths, verified_record, identity)
    if reused is not None:
        return reused
    request = {
        "args": args,
        "commit": commit,
        "client_commit": client_commit,
        "version": version,
        "release_name": release_name,
        "bundle_377": bundle_377,
        "g377_root": g377_root,
        "g377_version": g377_version,
        "verified_catalog": verified_catalog,
        "catalog_identity": catalog_identity,
        "paths": paths,
    }
    return _prepare_create(repo, client_repo, request)


def build_worker(args):
    root = Path(args.worker_root).resolve()
    expect = worker_expect(root, args.commit, args.platform)
    if (args.platform == "windows") != (os.name == "nt"):
        raise ReleaseError("Windows packages must be built on Windows")
    if args.platform == "macos" and sys.platform != "darwin":
        raise ReleaseError("macOS packages must be built on macOS")
    if args.platform == "linux" and not sys.platform.startswith("linux"):
        raise ReleaseError("Linux packages must be built on Linux")
    for name, record in expect["archives"].items():
        verify_file_record(root / name, record, name)
    source = root / "source"
    inputs = root / "inputs"
    safe_extract_tar(root / "source.tar.gz", source)
    safe_extract_tar(root / "inputs.tar.gz", inputs)
    target = root / "cache/target"
    environment = native_build_environment(
        expect, inputs, target, args.platform, args.rusty_v8_archive
    )
    _worker.worker_bootstrap(args, root, source, environment)
    log_path = _worker.worker_native_build(args, root, source, environment)
    bundle_377 = _worker.worker_bundle_377(expect, inputs)
    _worker.worker_require_game_data(
        args, log_path, source, bundle_377, require_embedded_game_data
    )
    profile, artifacts, extra_nav_revisions = _worker.worker_artifacts(
        args.platform, expect, target, bundle_377
    )
    rustc = run(["rustc", "-Vv"], cwd=source, env=environment, capture=True)
    validate_rustc_host(rustc, args.platform)
    receipt_path = _worker.worker_build_receipt(
        args, root, expect, profile, artifacts, rustc
    )
    package_command = _worker.worker_package_command(
        args, root, source, expect, profile, receipt_path=receipt_path,
        extra_nav_revisions=extra_nav_revisions
    )
    package_command = _worker.worker_map_package_arguments(
        package_command, expect, inputs, bundle_377
    )
    _worker.worker_macos_package_arguments(args, package_command)
    _worker.worker_finish(
        args, root, expect, receipt_path, package_command,
        source=source, environment=environment, run=run,
    )


def stage_payload(args, platform, commit_root, payload):
    # Every helper resolves through this module's globals, so a patched
    # release attribute is what release_lib.staging's stager calls.
    return _stage.stage_payload(args, platform, commit_root, payload, {
        "safe_extract_tar": safe_extract_tar,
        "linux_root": linux_root,
        "linux_run": linux_run,
        "linux_put": linux_put,
        "windows_root": windows_root,
        "windows_transport": windows_transport,
        "powershell_root_assignment": powershell_root_assignment,
    })


def dispatch_build(args, platform, root):
    if platform == "macos":
        worker = argparse.Namespace(**vars(args))
        worker.worker_root = root
        worker.platform = platform
        build_worker(worker)
        return
    if platform == "linux":
        command = ["python3", "-u", "release.py", "build", "--commit", args.commit,
                   "--platform", platform, "--worker-root", "."]
        linux_run(args, f"cd {shlex.quote(root)} && {shlex.join(command)}")
        return
    command = ["python", "-u", "release.py", "build", "--commit", args.commit,
               "--platform", platform, "--worker-root", ".",
               "--rusty-v8-archive", args.rusty_v8_archive]
    script = (
        f"{powershell_root_assignment(root)}; "
        "Set-Location $root; "
        + "& " + " ".join(powershell_quote(value) for value in command)
    )
    windows_transport(args, "run", script)


def build_controller(args):
    repo = Path(args.repo_root or Path(__file__).resolve().parents[2]).resolve()
    require_commit(args.commit)
    run_git(repo, "cat-file", "-e", f"{args.commit}^{{commit}}")
    client_commit = client_commit_at(repo, args.commit)
    version = version_at(repo, args.commit)
    if args.dry_run:
        print(json.dumps(render_build_plan(args, args.commit, client_commit, version),
                         indent=2, sort_keys=True))
        return
    platforms = selected_platforms(args.platform)
    validate_remote_roots(args, platforms)
    if "windows" in platforms:
        if not args.windows_host:
            raise ReleaseError("Windows build requires --windows-host or RELEASE_WINDOWS_HOST")
        if not args.rusty_v8_archive:
            raise ReleaseError("Windows build requires --rusty-v8-archive or RUSTY_V8_ARCHIVE")
    if "macos" in platforms and not args.sign_identity:
        raise ReleaseError("macOS build requires --sign-identity or RELEASE_SIGN_IDENTITY")
    if args.reset_prepared:
        if not args.work_dir:
            raise ReleaseError("--reset-prepared requires --work-dir")
        shutil.rmtree(Path(args.work_dir).resolve() / args.commit / "prepared",
                      ignore_errors=True)
    commit_root, payload, _expect = prepare_payload(args, repo, args.commit, client_commit, version)
    for platform in platforms:
        if args.force_platform:
            clear_platform_stage(args, platform, commit_root)
        root = stage_payload(args, platform, commit_root, payload)
        dispatch_build(args, platform, root)


def _finalize_macos_notarization(args, base, manifest, archive, notary_file):
    """The macOS notarization step: submit when no id is known yet, then
    staple and validate; returns the accepted notarization id."""
    if not manifest.get("signed"):
        raise ReleaseError("refusing to notarize an unsigned macOS package")
    notarization_id = args.notarization_id
    if not notarization_id and notary_file.is_file():
        notarization_id = notary_file.read_text().strip()
    if not notarization_id:
        archive.unlink(missing_ok=True)
        create_archive(base, "macos", archive)
        output = run([
            "xcrun", "notarytool", "submit", archive,
            "--keychain-profile", args.notary_profile,
            "--wait", "--output-format", "json",
        ], capture=True)
        result = json.loads(output)
        if result.get("status") != "Accepted" or not result.get("id"):
            raise ReleaseError(f"Apple did not accept the package: {result}")
        notarization_id = result["id"]
        notary_file.write_text(notarization_id + "\n")
    run(["xcrun", "stapler", "staple", base / "274bot.app"])
    run(["xcrun", "stapler", "validate", base / "274bot.app"])
    return notarization_id


def finalize_worker(args):
    root = Path(args.worker_root).resolve()
    expect = worker_expect(root, args.commit, args.platform)
    validate_tag(args.tag, expect["version"])
    staged = root / package_base(expect, args.platform)
    base = root / release_base(args.tag, args.platform)
    if staged != base and staged.is_dir():
        if base.exists():
            raise ReleaseError(f"both {staged.name} and {base.name} are staged")
        staged.rename(base)
    if not base.is_dir():
        raise ReleaseError(f"staged package is missing: {staged}")
    notes = Path(args.release_notes).resolve()
    if not notes.is_file():
        raise ReleaseError(f"release notes are missing: {notes}")
    manifest_path = base / "release-manifest.json"
    manifest = json.loads(manifest_path.read_text())
    validate_release_identity(expect, manifest, args.tag)
    archive = root / (base.name + ARCHIVE_SUFFIX[args.platform])
    notary_file = root / "notarization-id.txt"
    notarization_id = None
    if args.platform == "macos":
        notarization_id = _finalize_macos_notarization(
            args, base, manifest, archive, notary_file
        )
    archive.unlink(missing_ok=True)
    finalize_manifest(base, args.platform, args.tag, notes, notarization_id)
    create_archive(base, args.platform, archive)
    if args.platform == "macos":
        run(["spctl", "-a", "-vv", base / "274bot.app"])
    result = {
        "platform": args.platform,
        "archive": archive.name,
        "sha256": sha256_file(archive),
        "bytes": archive.stat().st_size,
        "notarization_id": notarization_id,
    }
    write_json(root / f"{args.platform}-finalize-result.json", result)
    print(json.dumps(result, indent=2, sort_keys=True))
    return archive


def _finalize_controller_inputs(args):
    """Validate the finalize request and return (platforms, notes, commit_root)."""
    if not args.work_dir or not args.release_notes or not args.tag:
        raise ReleaseError("finalize requires --work-dir, --release-notes, and --tag")
    notes = Path(args.release_notes).resolve()
    if not notes.is_file():
        raise ReleaseError(f"release notes are missing: {notes}")
    platforms = selected_platforms(args.platform)
    if "windows" in platforms and not args.windows_host:
        raise ReleaseError("Windows finalization requires --windows-host or RELEASE_WINDOWS_HOST")
    validate_remote_roots(args, platforms)
    commit_root = Path(args.work_dir).resolve() / args.commit
    expect_path = commit_root / "prepared/expect.json"
    if not expect_path.is_file():
        raise ReleaseError(f"prepared manifest is missing: {expect_path}")
    expect = json.loads(expect_path.read_text())
    validate_tag(args.tag, expect["version"])
    return platforms, notes, commit_root


def _finalize_local(args, platform, commit_root, notes, destination):
    worker = argparse.Namespace(**vars(args))
    worker.worker_root = commit_root / "macos"
    worker.platform = platform
    archive = finalize_worker(worker)
    shutil.copy2(archive, destination)


def _finalize_linux(args, platform, notes, destination):
    root = linux_root(args, args.commit)
    linux_put(args, notes, f"{root}/RELEASE-NOTES.md")
    command = ["python3", "-u", "release.py", "finalize", "--commit", args.commit,
               "--platform", platform, "--worker-root", ".", "--tag", args.tag,
               "--release-notes", "RELEASE-NOTES.md"]
    linux_run(args, f"cd {shlex.quote(root)} && {shlex.join(command)}")
    linux_get(args, f"{root}/{destination.name}", destination)


def _finalize_windows(args, platform, notes, destination):
    root = windows_root(args, args.commit)
    windows_transport(args, "put", notes, f"{root}/RELEASE-NOTES.md")
    command = ["python", "-u", "release.py", "finalize", "--commit", args.commit,
               "--platform", platform, "--worker-root", ".", "--tag", args.tag,
               "--release-notes", "RELEASE-NOTES.md"]
    script = (
        f"{powershell_root_assignment(root)}; "
        "Set-Location $root; "
        + "& " + " ".join(powershell_quote(value) for value in command)
    )
    windows_transport(args, "run", script)
    windows_transport(args, "get", f"{root}/{destination.name}", destination)


def finalize_controller(args):
    require_commit(args.commit)
    if args.dry_run:
        print(json.dumps(render_finalize_plan(args), indent=2, sort_keys=True))
        return
    platforms, notes, commit_root = _finalize_controller_inputs(args)
    notes = compose_release_notes(notes, commit_root / "RELEASE-NOTES.md")
    args.release_notes = notes
    artifact_dir = Path(args.artifact_dir).resolve() if args.artifact_dir else commit_root / "artifacts"
    artifact_dir.mkdir(parents=True, exist_ok=True)
    for platform in platforms:
        destination = artifact_dir / (release_base(args.tag, platform) + ARCHIVE_SUFFIX[platform])
        if destination.exists():
            raise ReleaseError(f"refusing to overwrite release archive: {destination}")
        if platform == "macos":
            _finalize_local(args, platform, commit_root, notes, destination)
        elif platform == "linux":
            _finalize_linux(args, platform, notes, destination)
        else:
            _finalize_windows(args, platform, notes, destination)
        update_sha256s(artifact_dir, args.tag)
    print(artifact_dir / "SHA256SUMS")


def verify_worker(args):
    root = Path(args.worker_root).resolve()
    archive = Path(args.archive).resolve()
    with tempfile.TemporaryDirectory(prefix=f"274bot-verify-{args.platform}-", dir=root) as temporary:
        destination = Path(temporary) / "extracted"
        base, manifest, help_results = verify_package_archive(
            archive, destination,
            expected_platform=args.platform,
            expected_commit=args.commit,
            run_help=True,
        )
        revision = manifest.get("revision")
        if revision not in (274, 289, 377):
            raise ReleaseError(f"unsupported release revision: {revision!r}")

        native_checks = []
        if args.platform == "macos":
            verify_macos_linkage(base)
            app = base / "274bot.app"
            for target in (base / "panel-play", base / "tui-play", app):
                run(["codesign", "--verify", "--strict", "--verbose=2", target])
            run(["xcrun", "stapler", "validate", app])
            run(["spctl", "-a", "-vv", app])
            native_checks = ["otool-linkage", "codesign", "stapler", "gatekeeper"]
        result = {
            "platform": args.platform,
            "archive": archive.name,
            "host_commit": manifest["host_commit"],
            "client_commit": manifest["client_commit"],
            "status": manifest["status"],
            "verified_files": len(manifest["files"]),
            "help": help_results,
            "native_checks": native_checks,
        }
    print(json.dumps(result, indent=2, sort_keys=True))


def _verify_controller_inputs(args):
    """Validate the verify request and return (selected, candidates, artifact_dir)."""
    if not args.artifact_dir:
        raise ReleaseError("verify requires --artifact-dir")
    selected = selected_platforms(args.platform)
    validate_remote_roots(args, selected)
    if "windows" in selected and not args.windows_host:
        raise ReleaseError("Windows verification requires --windows-host or RELEASE_WINDOWS_HOST")
    artifact_dir = Path(args.artifact_dir).resolve()
    candidates = discover_candidate_archives(artifact_dir)
    missing = set(selected) - set(candidates)
    if missing:
        raise ReleaseError(
            "missing requested release archives: " + ", ".join(sorted(missing))
        )
    verify_sha256s(artifact_dir, candidates)
    return selected, candidates, artifact_dir


def _verify_platform_map_plans(platform, archive, temporary, commit):
    """Extract one candidate; return (base, revisions) when it ships map
    bundles, or None when it ships none."""
    destination = Path(temporary) / platform
    base, manifest, _ = verify_package_archive(
        archive,
        destination,
        expected_platform=platform,
        expected_commit=commit,
        run_help=False,
    )
    revision = manifest.get("revision")
    if revision not in (274, 289, 377):
        raise ReleaseError(f"unsupported release revision: {revision!r}")
    # This parser is architecture-independent. Check each staged
    # payload here, before native workers are dispatched remotely.
    revs = staged_map_revisions(base, revision, manifest)
    if not revs:
        return None
    return base, revs


def _verify_map_catalogues(candidates, selected, commit):
    """Extract each candidate, check its manifest and map catalogues, and
    return the per-platform catalogue receipts."""
    integrity_platforms = PLATFORMS if set(candidates) == set(PLATFORMS) else selected
    map_catalogues = {}
    host_checkout_checked = False
    with tempfile.TemporaryDirectory(prefix="274bot-release-verify-") as temporary:
        for platform in integrity_platforms:
            plan = _verify_platform_map_plans(
                platform, candidates[platform], temporary, commit
            )
            if plan is None:
                continue
            base, revs = plan
            if not host_checkout_checked:
                require_clean_checkout(
                    Path(__file__).resolve().parents[2], commit, "host"
                )
                host_checkout_checked = True
            map_catalogues[platform] = {
                str(rev): verify_staged_map_catalogue(base, rev) for rev in revs
            }
    return map_catalogues


def _verify_native(args, platform, archive):
    """Run one platform's native verification: locally on macOS, remotely
    on the Linux builder or through windows-ssh.py."""
    if platform == "macos":
        worker = argparse.Namespace(**vars(args))
        worker.platform = platform
        worker.worker_root = Path(tempfile.gettempdir())
        worker.archive = archive
        verify_worker(worker)
        return
    if platform == "linux":
        root = linux_root(args, args.commit)
        linux_run(args, f"mkdir -p {shlex.quote(root)}")
        linux_put(args, Path(__file__), f"{root}/release.py")
        linux_put(args, archive, f"{root}/{archive.name}")
        command = ["python3", "-u", "release.py", "verify", "--commit", args.commit,
                   "--platform", platform, "--worker-root", ".", "--archive", archive.name]
        linux_run(args, f"cd {shlex.quote(root)} && {shlex.join(command)}")
        return
    root = windows_root(args, args.commit)
    create = (
        f"{powershell_root_assignment(root)}; "
        "New-Item -ItemType Directory -Force $root | Out-Null"
    )
    windows_transport(args, "run", create)
    windows_transport(args, "put", Path(__file__), f"{root}/release.py")
    windows_transport(args, "put", archive, f"{root}/{archive.name}")
    command = ["python", "-u", "release.py", "verify", "--commit", args.commit,
               "--platform", platform, "--worker-root", ".", "--archive", archive.name]
    script = (
        f"{powershell_root_assignment(root)}; "
        "Set-Location $root; "
        + "& " + " ".join(powershell_quote(value) for value in command)
    )
    windows_transport(args, "run", script)


def verify_controller(args):
    require_commit(args.commit)
    if args.dry_run:
        print(json.dumps(render_verify_plan(args), indent=2, sort_keys=True))
        return
    selected, candidates, _artifact_dir = _verify_controller_inputs(args)
    map_catalogues = _verify_map_catalogues(candidates, selected, args.commit)
    native_archives = {platform: candidates[platform] for platform in selected}
    for platform, archive in native_archives.items():
        _verify_native(args, platform, archive)
    print(json.dumps(
        {"verified": sorted(native_archives), "map_catalogues": map_catalogues},
        indent=2,
    ))


def clean_controller(args):
    require_commit(args.commit)
    if not args.work_dir:
        raise ReleaseError("clean requires --work-dir")
    commit_root = Path(args.work_dir).resolve() / args.commit
    if args.mode == "reset-prepared":
        shutil.rmtree(commit_root / "prepared", ignore_errors=True)
        print(commit_root / "prepared")
        return
    platforms = selected_platforms(args.platform)
    if "windows" in platforms and not args.windows_host:
        raise ReleaseError("Windows cleanup requires --windows-host or RELEASE_WINDOWS_HOST")
    validate_remote_roots(args, platforms)
    for platform in platforms:
        if args.mode == "reset-platform":
            clear_platform_stage(args, platform, commit_root)
            continue
        if platform == "macos":
            retained = retain_release_outputs(commit_root / platform, args.commit, platform)
            print(json.dumps({"platform": platform, "retained": retained}, sort_keys=True))
        elif platform == "linux":
            root = linux_root(args, args.commit)
            command = ["python3", "-u", "release.py", "clean", "--commit", args.commit,
                       "--platform", platform, "--worker-root", ".", "--mode", "retain"]
            linux_run(args, f"cd {shlex.quote(root)} && {shlex.join(command)}")
        else:
            root = windows_root(args, args.commit)
            command = ["python", "-u", "release.py", "clean", "--commit", args.commit,
                       "--platform", platform, "--worker-root", ".", "--mode", "retain"]
            script = (
                f"{powershell_root_assignment(root)}; "
                "Set-Location $root; "
                + "& " + " ".join(powershell_quote(value) for value in command)
            )
            windows_transport(args, "run", script)


def parser():
    return _cli.build_parser(__doc__)


def _main_worker(arguments):
    if arguments.command == "build":
        build_worker(arguments)
    elif arguments.command == "finalize":
        finalize_worker(arguments)
    elif arguments.command == "verify":
        verify_worker(arguments)
    else:
        retained = retain_release_outputs(
            arguments.worker_root, arguments.commit, arguments.platform
        )
        print(json.dumps({
            "platform": arguments.platform,
            "retained": retained,
        }, sort_keys=True))


def _main_controller(arguments):
    if arguments.command == "build":
        build_controller(arguments)
    elif arguments.command == "finalize":
        finalize_controller(arguments)
    elif arguments.command == "verify":
        verify_controller(arguments)
    else:
        clean_controller(arguments)


def main(argv=None):
    arguments = parser().parse_args(argv)
    try:
        if arguments.worker_root:
            _main_worker(arguments)
        else:
            _main_controller(arguments)
    except (ReleaseError, OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        parser().error(str(error))


if __name__ == "__main__":
    main()
