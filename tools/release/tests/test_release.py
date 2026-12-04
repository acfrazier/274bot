import argparse
import contextlib
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
import release


def load_windows_transport():
    spec = importlib.util.spec_from_file_location("windows_ssh", TOOLS / "windows-ssh.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

def load_packager():
    spec = importlib.util.spec_from_file_location("release_package", TOOLS / "package.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


windows_ssh = load_windows_transport()
release_package = load_packager()



class ReleaseInputTests(unittest.TestCase):

    def test_source_export_replaces_gitlink_with_exact_client_tree(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            host = root / "host"
            client = root / "client"
            for repository in (host, client):
                repository.mkdir()
                subprocess.run(["git", "init", "-q", repository], check=True)
            (client / "client.txt").write_text("client source")
            subprocess.run(["git", "-C", client, "add", "client.txt"], check=True)
            subprocess.run([
                "git", "-C", client, "-c", "user.name=Test", "-c",
                "user.email=test@example.invalid", "commit", "-qm", "client",
            ], check=True)
            client_commit = subprocess.check_output(
                ["git", "-C", client, "rev-parse", "HEAD"], text=True
            ).strip()
            (host / "host.txt").write_text("host source")
            subprocess.run(["git", "-C", host, "add", "host.txt"], check=True)
            subprocess.run([
                "git", "-C", host, "update-index", "--add", "--cacheinfo",
                f"160000,{client_commit},vendor/fr-client-rust",
            ], check=True)
            subprocess.run([
                "git", "-C", host, "-c", "user.name=Test", "-c",
                "user.email=test@example.invalid", "commit", "-qm", "host",
            ], check=True)
            host_commit = subprocess.check_output(
                ["git", "-C", host, "rev-parse", "HEAD"], text=True
            ).strip()
            archive = root / "source.tar.gz"

            release.create_source_archive(host, client, host_commit, client_commit, archive)

            with tarfile.open(archive) as source:
                names = {member.name for member in source.getmembers()}
            self.assertIn("host.txt", names)
            self.assertIn("vendor/fr-client-rust/client.txt", names)
            release.require_clean_checkout(client, client_commit, "client")
            (client / "untracked").write_text("dirty")
            with self.assertRaisesRegex(release.ReleaseError, "dirty"):
                release.require_clean_checkout(client, client_commit, "client")












OTOOL_L = """\
/pkg/panel-play:
\t/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit (compatibility version 45.0.0, current version 2775.10.103)
\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1359.0.0)
\t/usr/lib/libiconv.2.dylib (compatibility version 7.0.0, current version 7.0.0)
\t@rpath/libfoo.dylib (compatibility version 1.0.0, current version 1.0.0)
\t/opt/local/lib/libbz2.1.0.dylib (compatibility version 1.0.0, current version 1.0.8)
"""

OTOOL_LOAD_COMMANDS = """\
/pkg/panel-play:
Load command 0
      cmd LC_SEGMENT_64
  cmdsize 72
Load command 9
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform 1
    minos 11.0
      sdk 27.0
   ntools 1
Load command 12
      cmd LC_RPATH
  cmdsize 40
     path @executable_path/../Frameworks (offset 12)
Load command 13
      cmd LC_RPATH
  cmdsize 32
     path /opt/local/lib (offset 12)
Load command 14
      cmd LC_LOAD_DYLIB
  cmdsize 56
     name /usr/lib/libSystem.B.dylib (offset 24)
"""

OTOOL_LOAD_COMMANDS_LEGACY = """\
/pkg/panel-play:
Load command 8
      cmd LC_VERSION_MIN_MACOSX
  cmdsize 16
  version 11.0
      sdk 11.0
"""

OTOOL_LOAD_COMMANDS_IOS_ONLY = """\
/pkg/panel-play:
Load command 3
      cmd LC_SOURCE_VERSION
  cmdsize 16
  version 0.0
Load command 8
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform 2
    minos 11.0
      sdk 18.0
"""

OTOOL_LOAD_COMMANDS_CATALYST_ONLY = """\
/pkg/panel-play:
Load command 3
      cmd LC_SOURCE_VERSION
  cmdsize 16
  version 0.0
Load command 8
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform 6
    minos 11.0
      sdk 14.0
"""

OTOOL_LOAD_COMMANDS_MACOS_AND_CATALYST = """\
/pkg/panel-play:
Load command 8
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform 1
    minos 11.0
      sdk 27.0
Load command 9
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform 6
    minos 14.0
      sdk 14.0
"""

OTOOL_LOAD_COMMANDS_NO_PLATFORM = """\
/pkg/panel-play:
Load command 8
      cmd LC_BUILD_VERSION
  cmdsize 32
    minos 11.0
      sdk 27.0
"""

OTOOL_LOAD_COMMANDS_ABOVE_FLOOR = """\
/pkg/panel-play:
Load command 8
      cmd LC_BUILD_VERSION
  cmdsize 32
 platform 1
    minos 14.0
      sdk 14.0
"""










class PackageKeychainTests(unittest.TestCase):
    def test_fake_security_and_codesign_use_selected_keychain(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            inputs = root / "inputs"
            nav = inputs / "nav/274"
            nav.mkdir(parents=True)
            artifacts = {}
            for name in ("panel-play", "tui-play"):
                path = inputs / name
                path.write_bytes(name.encode())
                artifacts[name] = path
            for name in release.NAV_NAMES:
                path = nav / name
                path.write_bytes(name.encode())
                artifacts[f"nav/274/{name}"] = path
            receipt_path = root / "build-receipt.json"
            receipt_path.write_text(json.dumps({
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "target": "aarch64-apple-darwin",
                "rustc": "rustc test",
                "features": "default",
                "built_at": "2026-11-23T00:00:00Z",
                "files": {
                    name: release_package.digest(path)
                    for name, path in artifacts.items()
                },
            }))
            metadata = json.dumps({
                "packages": [{"name": "panel", "version": "0.1.9"}],
            })
            identity = "AABBCCDDEEFF"
            env_keychain = root / "env.keychain"
            cli_keychain = root / "cli.keychain"
            security_calls = []
            codesign_calls = []

            def fake_run(*command):
                command = tuple(map(str, command))
                if command[0] == "cargo":
                    return metadata
                if command[0] == "security":
                    security_calls.append(command)
                    return f'  1) {identity} "Developer ID Application: Test"'
                self.fail(f"unexpected package command: {command}")

            def fake_codesign(command, **kwargs):
                self.assertTrue(kwargs.get("check"))
                codesign_calls.append([str(part) for part in command])
                return subprocess.CompletedProcess(command, 0)

            cases = (
                ("environment", None, env_keychain, {"RELEASE_KEYCHAIN": str(env_keychain)}),
                ("argument", cli_keychain, cli_keychain, {
                    "RELEASE_KEYCHAIN": str(env_keychain),
                }),
                ("default", None, None, {}),
            )
            for label, cli_path, expected_path, environment in cases:
                with self.subTest(source=label):
                    output = root / f"output-{label}"
                    argv = [
                        "package.py", "--platform", "macos",
                        "--input", str(inputs), "--output", str(output),
                        "--build-receipt", str(receipt_path), "--revision", "274",
                        "--sign-identity", identity,
                    ]
                    if cli_path:
                        argv += ["--keychain", str(cli_path)]
                    security_start = len(security_calls)
                    codesign_start = len(codesign_calls)
                    with mock.patch.object(release_package, "run", side_effect=fake_run), \
                            mock.patch.object(
                                release_package.subprocess, "run",
                                side_effect=fake_codesign,
                            ), \
                            mock.patch.object(sys, "argv", argv), \
                            mock.patch.dict(os.environ, environment, clear=True), \
                            contextlib.redirect_stdout(io.StringIO()), \
                            contextlib.redirect_stderr(io.StringIO()):
                        release_package.main()

                    expected_security = [
                        "security", "find-identity", "-v", "-p", "codesigning",
                    ]
                    if expected_path:
                        expected_security.append(str(expected_path))
                    self.assertEqual(list(security_calls[security_start]), expected_security)
                    sign_calls = [
                        call for call in codesign_calls[codesign_start:] if "--sign" in call
                    ]
                    self.assertEqual(len(sign_calls), 3)
                    for call in sign_calls:
                        if expected_path:
                            keychain_index = call.index("--keychain")
                            self.assertEqual(call[keychain_index + 1], str(expected_path))
                        else:
                            self.assertNotIn("--keychain", call)







class ReleaseDryRunTests(unittest.TestCase):
    def test_build_dry_run_does_not_write_to_home_or_evidence_root(self):
        repo = Path(release.__file__).resolve().parents[2]
        commit = release.run_git(repo, "rev-parse", "HEAD")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            home = root / "home"
            home.mkdir()
            evidence = root / "evidence" / "A7-1123"
            command = [
                sys.executable,
                "-B",
                str(Path(release.__file__).resolve()),
                "build",
                "--repo-root",
                str(repo),
                "--commit",
                commit,
                "--platform",
                "all",
                "--dry-run",
                "--work-dir",
                str(evidence),
                "--linux-remote-root",
                "/srv/evidence/A7-1123",
                "--windows-remote-root",
                "D:/evidence/A7-1123",
            ]
            environment = os.environ.copy()
            environment.update(
                HOME=str(home),
                USERPROFILE=str(home),
                TMPDIR=str(root),
                CARGO_HOME=str(home / ".cargo"),
            )
            result = subprocess.run(
                command,
                cwd=repo,
                env=environment,
                capture_output=True,
                check=False,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            plan = json.loads(result.stdout)
            self.assertEqual(plan["staging"]["work_dir"], str(evidence.resolve()))
            self.assertEqual(
                plan["staging"]["platform_roots"],
                {
                    "macos": str((evidence / commit / "macos").resolve()),
                    "linux": f"/srv/evidence/A7-1123/{commit}/linux",
                    "windows": f"D:/evidence/A7-1123/{commit}/windows",
                },
            )
            self.assertEqual(
                plan["staging"]["cargo_home"], "{worker_root}/cache/cargo"
            )
            self.assertEqual(list(home.iterdir()), [])
            self.assertFalse(evidence.exists())



class Revision377BundlingTests(unittest.TestCase):


    def test_package_bundles_377_navpack_alongside_274_and_as_standalone(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            profile = root / "release"
            profile.mkdir()
            files = {}
            for name in ("panel-play", "tui-play"):
                binary = profile / name
                binary.write_bytes(name.encode())
                binary.chmod(0o755)
                files[name] = release.sha256_file(binary)
            for rev in ("274", "377"):
                nav_dir = profile / "nav" / rev
                nav_dir.mkdir(parents=True)
                for name in release.NAV_NAMES:
                    payload = nav_dir / name
                    payload.write_bytes(f"{rev}-{name}".encode())
                    files[f"nav/{rev}/{name}"] = release.sha256_file(payload)
            receipt = root / "receipt.json"
            release.write_json(receipt, {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "target": "x86_64-unknown-linux-gnu",
                "rustc": "rustc 1.98.1",
                "features": "default",
                "built_at": "2026-11-27T00:00:00+00:00",
                "files": files,
            })
            out_combined = root / "pkg-combined"
            subprocess.run([
                sys.executable, str(TOOLS / "package.py"),
                "--platform", "linux",
                "--input", str(profile),
                "--output", str(out_combined),
                "--build-receipt", str(receipt),
                "--revision", "274",
                "--extra-revision", "377",
            ], check=True)
            manifest = json.loads((out_combined / "release-manifest.json").read_text())
            self.assertEqual(manifest["revision"], 274)
            self.assertEqual(manifest["bundled_revisions"], [274, 377])
            self.assertIn("nav/377/274bot.navpack", manifest["files"])
            self.assertTrue((out_combined / "nav/377/274bot.navpack").is_file())

            out_377 = root / "pkg-377"
            subprocess.run([
                sys.executable, str(TOOLS / "package.py"),
                "--platform", "linux",
                "--input", str(profile),
                "--output", str(out_377),
                "--build-receipt", str(receipt),
                "--revision", "377",
            ], check=True)
            manifest_377 = json.loads((out_377 / "release-manifest.json").read_text())
            self.assertEqual(manifest_377["revision"], 377)
            self.assertIn("nav/377/274bot.navpack", manifest_377["files"])

    def test_build_worker_end_to_end_bundles_377_and_refuses_unstaged_nav(self):
        platform = (
            "macos" if sys.platform == "darwin"
            else "windows" if os.name == "nt"
            else "linux"
        )
        suffix = ".exe" if platform == "windows" else ""
        rustc_line = f"rustc 1.98.1\nhost: {release.TARGET[platform]}\n"
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            src_stage = root / "src-stage"
            (src_stage / "tools/local-data").mkdir(parents=True)
            (src_stage / "tools/local-data/build.py").write_text("# stub\n")
            (src_stage / "tools/release").mkdir(parents=True)
            (src_stage / "tools/release/package.py").write_text("# stub\n")
            source_tar = root / "source.tar.gz"
            with tarfile.open(source_tar, "w:gz") as archive:
                for child in sorted(src_stage.iterdir(), key=lambda p: p.name):
                    release.add_tree_to_tar(archive, child, child.name)

            game_data_roots = {}
            for rev in ("274", "289", "377"):
                eng = root / f"in-engine-{rev}"
                cnt = root / f"in-content-{rev}"
                (eng / "data/pack/client").mkdir(parents=True)
                if rev == "377":
                    (eng / "data/pack/server").mkdir(parents=True)
                    (eng / "data/pack/server/loc.dat").write_bytes(b"loc")
                cnt.mkdir(parents=True)
                game_data_roots[f"GAME_DATA_{rev}_ENGINE"] = eng
                game_data_roots[f"GAME_DATA_{rev}_CONTENT"] = cnt
            rs2b0t = root / "in-rs2b0t"
            (rs2b0t / "src").mkdir(parents=True)
            snap_377 = root / "in-snap-377"
            (snap_377 / "18f6effb30302b8a").mkdir(parents=True)
            (snap_377 / "18f6effb30302b8a/maps.bin").write_bytes(b"maps377")
            inputs_tar = root / "inputs.tar.gz"
            release.create_inputs_archive(
                game_data_roots, rs2b0t, None, None, inputs_tar,
                snapshot_377_root=snap_377, snapshot_377_version="18f6effb30302b8a",
            )

            def run_case(stage_377_in_profile):
                worker = root / f"worker-{stage_377_in_profile}"
                worker.mkdir()
                shutil.copy2(source_tar, worker / "source.tar.gz")
                shutil.copy2(inputs_tar, worker / "inputs.tar.gz")
                expect = {
                    "schema": 3,
                    "verified_catalog": release.verified_catalog_record(b"", {}),
                    "host_commit": "a" * 40,
                    "client_commit": "b" * 40,
                    "platform": platform,
                    "version": "0.2.9",
                    "revision": 289,
                    "jobs": 2,
                    "bundle_377": True,
                    "snapshot_377_version": "18f6effb30302b8a",
                    "archives": {
                        "source.tar.gz": {
                            "sha256": release.sha256_file(worker / "source.tar.gz"),
                            "bytes": (worker / "source.tar.gz").stat().st_size,
                        },
                        "inputs.tar.gz": {
                            "sha256": release.sha256_file(worker / "inputs.tar.gz"),
                            "bytes": (worker / "inputs.tar.gz").stat().st_size,
                        },
                    },
                }
                release.write_json(worker / "expect.json", expect)
                seen_package_cmd = []
                seen_cargo_env = {}

                def fake_subprocess_run(cmd, *, cwd=None, env=None, stdout=None, stderr=None, check=False, text=False, capture_output=False):
                    cmd_strs = [str(part) for part in cmd]
                    source_dir = Path(cwd)
                    if cmd_strs[1:2] and cmd_strs[1].endswith("tools/local-data/build.py"):
                        self.assertIn("GAME_DATA_377_ENGINE", env)
                        self.assertIn("GAME_DATA_377_CONTENT", env)
                        gd = source_dir / "crates/api/data/game-data/377.json"
                        gd.parent.mkdir(parents=True, exist_ok=True)
                        gd.write_text('{"revision":377}\n')
                        for rev in ("274", "289", "377"):
                            nav_dir = source_dir / "target/local-data/nav" / rev
                            nav_dir.mkdir(parents=True, exist_ok=True)
                            for name in release.NAV_NAMES:
                                (nav_dir / name).write_bytes(f"{rev}-{name}".encode())
                        return subprocess.CompletedProcess(cmd, 0, "", "")
                    if cmd_strs[:2] == ["cargo", "clean"]:
                        return subprocess.CompletedProcess(cmd, 0, "", "")
                    if cmd_strs[:2] == ["cargo", "build"]:
                        seen_cargo_env.update(env)
                        profile_dir = Path(env["CARGO_TARGET_DIR"]) / "release"
                        profile_dir.mkdir(parents=True, exist_ok=True)
                        for bin_name in ("panel-play", "tui-play"):
                            (profile_dir / (bin_name + suffix)).write_bytes(bin_name.encode())
                        revs_to_stage = ["289"] + (["377"] if stage_377_in_profile else [])
                        for rev in revs_to_stage:
                            dst = profile_dir / "nav" / rev
                            dst.mkdir(parents=True, exist_ok=True)
                            for name in release.NAV_NAMES:
                                (dst / name).write_bytes(f"staged-{rev}-{name}".encode())
                        rows = [
                            {
                                "reason": "compiler-artifact",
                                "package_id": "api-pkg",
                                "target": {"name": "api", "kind": ["lib"]},
                                "features": ["embedded-game-data"],
                            },
                            {
                                "reason": "build-script-executed",
                                "package_id": "api-pkg",
                                "cfgs": [],
                            },
                        ]
                        if stdout is not None:
                            stdout.write("\n".join(json.dumps(r) for r in rows) + "\n")
                        return subprocess.CompletedProcess(cmd, 0, "", "")
                    if cmd_strs == ["rustc", "-Vv"]:
                        return subprocess.CompletedProcess(cmd, 0, rustc_line, "")
                    if cmd_strs[1:2] and cmd_strs[1].endswith("tools/release/package.py"):
                        seen_package_cmd.extend(cmd_strs)
                        out_dir = Path(cmd_strs[cmd_strs.index("--output") + 1])
                        out_dir.mkdir(parents=True, exist_ok=True)
                        (out_dir / "release-manifest.json").write_text('{"revision":289}\n')
                        return subprocess.CompletedProcess(cmd, 0, "", "")
                    raise AssertionError(f"unexpected subprocess command: {cmd_strs}")

                args = argparse.Namespace(
                    worker_root=str(worker),
                    commit=expect["host_commit"],
                    platform=platform,
                    rusty_v8_archive="v8.a" if platform == "windows" else None,
                    sign_identity="Test Identity" if platform == "macos" else None,
                    app_profile="289" if platform == "macos" else None,
                    keychain=None,
                    notary_profile=None,
                )
                with mock.patch.object(release.subprocess, "run", side_effect=fake_subprocess_run), \
                     mock.patch.object(release, "run", side_effect=lambda cmd, *, cwd=None, env=None, capture=False: fake_subprocess_run(cmd, cwd=cwd, env=env).stdout):
                    release.build_worker(args)
                return worker, seen_cargo_env, seen_package_cmd

            worker_ok, cargo_env, pkg_cmd = run_case(stage_377_in_profile=True)
            self.assertEqual(cargo_env["BOT_NAV_EXTRA_REVISIONS"], "377")
            self.assertIn("--extra-revision", pkg_cmd)
            self.assertEqual(pkg_cmd[pkg_cmd.index("--extra-revision") + 1], "377")
            self.assertIn("--extra-map-cache", pkg_cmd)
            self.assertTrue(
                pkg_cmd[pkg_cmd.index("--extra-map-cache") + 1].startswith("377=")
            )
            self.assertIn("--extra-map-unpack", pkg_cmd)
            self.assertTrue(
                pkg_cmd[pkg_cmd.index("--extra-map-unpack") + 1].endswith("snapshots-377")
            )
            receipt = json.loads((worker_ok / f"{platform}-build-receipt.json").read_text())
            self.assertIn("nav/377/274bot.navpack", receipt["files"])
            self.assertIn("nav/289/274bot.navpack", receipt["files"])

            # Without cargo build staging nav/377, build_worker must fail closed
            # rather than silently copying from target/local-data/nav/377.
            with self.assertRaisesRegex(release.ReleaseError, "build omitted required artifact"):
                run_case(stage_377_in_profile=False)

    def test_package_bakes_289_and_377_map_bundles_and_rejects_bad_flags_or_stray_files(self):
        stub_tui = """#!/usr/bin/env python3
import hashlib, json, os, sys
from pathlib import Path
args = sys.argv[1:]
out = Path(args[args.index('--map-bundle') + 1])
rev = args[args.index('--revision') + 1]
key = f'{int(rev):064x}'
cat_key = f'{int(rev) + 1:064x}'
tile = f'tile-{rev}'.encode()
tile_rel = 'terrain/p0/l0/0_0.png'
img_dir = out / 'map' / rev / 'images' / key
(img_dir / 'terrain/p0/l0').mkdir(parents=True, exist_ok=True)
(img_dir / tile_rel).write_bytes(tile)
img_manifest = {
    'identity': {'revision': int(rev), 'policy': '0' * 64},
    'key': key,
    'tiles': [{
        'key': {'plane': 0, 'lod': 0, 'x': 0, 'z': 0},
        'payload': {'bytes': len(tile), 'sha256': hashlib.sha256(tile).hexdigest()},
    }],
}
img_manifest_bytes = json.dumps(img_manifest).encode()
(img_dir / 'manifest.json').write_bytes(img_manifest_bytes)
images = {
    'identity': img_manifest['identity'],
    'key': key,
    'manifest': {'bytes': len(img_manifest_bytes), 'sha256': hashlib.sha256(img_manifest_bytes).hexdigest()},
    'tiles': 1,
    'tile_bytes': len(tile),
}
(out / 'map' / rev / '274bot.mapimages.json').write_bytes(json.dumps(images).encode())
cat_dir = out / 'map' / rev / 'catalogues' / cat_key
cat_dir.mkdir(parents=True, exist_ok=True)
pois_bytes = json.dumps({'identity': img_manifest['identity'], 'records': [{'id': rev}]}).encode()
(cat_dir / 'client-pois.json').write_bytes(pois_bytes)
cat_manifest = {
    'identity': img_manifest['identity'],
    'key': cat_key,
    'record_count': 1,
    'payload': {'bytes': len(pois_bytes), 'sha256': hashlib.sha256(pois_bytes).hexdigest()},
}
cat_manifest_bytes = json.dumps(cat_manifest).encode()
(cat_dir / 'manifest.json').write_bytes(cat_manifest_bytes)
catalogue = {
    'identity': img_manifest['identity'],
    'key': cat_key,
    'manifest': {'bytes': len(cat_manifest_bytes), 'sha256': hashlib.sha256(cat_manifest_bytes).hexdigest()},
    'records': 1,
    'payload_bytes': len(pois_bytes),
}
(out / 'map' / rev / '274bot.mapcatalogue.json').write_bytes(json.dumps(catalogue).encode())
if os.environ.get('STUB_DROP_STRAY_MAP_FILE') == '1':
    (out / 'map' / 'stray.txt').write_text('unexpected')
print(json.dumps({'images': images, 'catalogue': catalogue}))
"""
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            profile = root / "release"
            profile.mkdir()
            files = {}
            panel = profile / "panel-play"
            panel.write_bytes(b"panel-play")
            panel.chmod(0o755)
            files["panel-play"] = release.sha256_file(panel)
            tui = profile / "tui-play"
            tui.write_text(stub_tui)
            tui.chmod(0o755)
            files["tui-play"] = release.sha256_file(tui)
            for rev in ("289", "377"):
                nav_dir = profile / "nav" / rev
                nav_dir.mkdir(parents=True)
                for name in release.NAV_NAMES:
                    payload = nav_dir / name
                    payload.write_bytes(f"{rev}-{name}".encode())
                    files[f"nav/{rev}/{name}"] = release.sha256_file(payload)
            cache_289 = root / "cache-289"
            unpack_289 = root / "unpack-289"
            cache_377 = root / "cache-377"
            unpack_377 = root / "unpack-377"
            for d in (cache_289, unpack_289, cache_377, unpack_377):
                d.mkdir()
            receipt = root / "receipt.json"
            release.write_json(receipt, {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "target": "aarch64-apple-darwin",
                "rustc": "rustc 1.98.1",
                "features": "default",
                "built_at": "2026-11-28T00:00:00+00:00",
                "files": files,
            })
            out = root / "pkg-both"
            base_cmd = [
                sys.executable, str(TOOLS / "package.py"),
                "--platform", "macos",
                "--input", str(profile),
                "--build-receipt", str(receipt),
                "--revision", "289",
                "--extra-revision", "377",
                "--map-cache", str(cache_289),
                "--map-unpack", str(unpack_289),
                "--extra-map-cache", f"377={cache_377}",
                "--extra-map-unpack", f"377={unpack_377}",
            ]
            subprocess.run(base_cmd + ["--output", str(out)], check=True)
            manifest = json.loads((out / "release-manifest.json").read_text())
            self.assertEqual(manifest["map_images"]["identity"]["revision"], 289)
            self.assertEqual(manifest["map_catalogue"]["identity"]["revision"], 289)
            self.assertIn("377", manifest["extra_map_bundles"])
            self.assertEqual(
                manifest["extra_map_bundles"]["377"]["map_images"]["identity"]["revision"],
                377,
            )
            self.assertTrue((out / "map/289/274bot.mapimages.json").is_file())
            self.assertTrue((out / "map/377/274bot.mapimages.json").is_file())
            self.assertTrue((out / "274bot.app/Contents/Resources/map/289/274bot.mapimages.json").is_file())
            self.assertTrue((out / "274bot.app/Contents/Resources/map/377/274bot.mapimages.json").is_file())

            # Unexpected stray file under map/ must fail verify_map_tree.
            bad_env = dict(os.environ, STUB_DROP_STRAY_MAP_FILE="1")
            stray_res = subprocess.run(
                base_cmd + ["--output", str(root / "pkg-stray")],
                env=bad_env, capture_output=True, text=True,
            )
            self.assertNotEqual(stray_res.returncode, 0)
            self.assertIn("unexpected files under map/", stray_res.stderr)

            # Unpaired or unknown --extra-map-* flags fail closed.
            unpaired = subprocess.run([
                sys.executable, str(TOOLS / "package.py"),
                "--platform", "linux",
                "--input", str(profile),
                "--output", str(root / "pkg-unpaired"),
                "--build-receipt", str(receipt),
                "--revision", "289",
                "--extra-revision", "377",
                "--map-cache", str(cache_289),
                "--map-unpack", str(unpack_289),
                "--extra-map-cache", f"377={cache_377}",
            ], capture_output=True, text=True)
            self.assertNotEqual(unpaired.returncode, 0)
            self.assertIn("must name the same revisions", unpaired.stderr)

    def test_inputs_archive_and_build_worker_wire_377_snapshot_and_reject_unpaired(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            game_data_roots = {}
            for rev in ("274", "289", "377"):
                eng = root / f"eng-{rev}"
                cnt = root / f"cnt-{rev}"
                (eng / "data/pack/client").mkdir(parents=True)
                cnt.mkdir(parents=True)
                game_data_roots[f"GAME_DATA_{rev}_ENGINE"] = eng
                game_data_roots[f"GAME_DATA_{rev}_CONTENT"] = cnt
            rs2b0t = root / "rs2b0t"
            (rs2b0t / "src").mkdir(parents=True)
            snap_377 = root / "snap-377"
            (snap_377 / "18f6effb30302b8a").mkdir(parents=True)
            (snap_377 / "18f6effb30302b8a/maps.bin").write_bytes(b"maps377")
            archive = root / "inputs.tar.gz"
            release.create_inputs_archive(
                game_data_roots, rs2b0t, None, None, archive,
                snapshot_377_root=snap_377, snapshot_377_version="18f6effb30302b8a",
            )
            with tarfile.open(archive, "r:gz") as tar:
                names = tar.getnames()
            self.assertIn("snapshots-377/18f6effb30302b8a/maps.bin", names)

            with self.assertRaisesRegex(release.ReleaseError, "--snapshot-377-version"):
                release.create_inputs_archive(
                    game_data_roots, rs2b0t, None, None, root / "bad1.tar.gz",
                    snapshot_377_root=snap_377, snapshot_377_version=None,
                )
            with self.assertRaisesRegex(release.ReleaseError, "--snapshot-377-root"):
                release.create_inputs_archive(
                    game_data_roots, rs2b0t, None, None, root / "bad2.tar.gz",
                    snapshot_377_root=None, snapshot_377_version="18f6effb30302b8a",
                )



if __name__ == "__main__":
    unittest.main()
