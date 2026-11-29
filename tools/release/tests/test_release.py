import argparse
import contextlib
import importlib.util
import io
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
import zipfile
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

def make_package_archive(root, platform, commit="a" * 40):
    expect = {"version": "0.1.9"}
    base = root / release.package_base(expect, platform)
    base.mkdir()
    suffix = ".exe" if platform == "windows" else ""
    for name in ("panel-play", "tui-play"):
        path = base / (name + suffix)
        path.write_bytes(name.encode())
        path.chmod(0o755)
    nav = base / "nav/289"
    nav.mkdir(parents=True)
    for name in release.NAV_NAMES:
        (nav / name).write_bytes(("same-" + name).encode())
    files = {
        path.relative_to(base).as_posix(): {
            "sha256": release.sha256_file(path), "bytes": path.stat().st_size,
        }
        for path in base.rglob("*") if path.is_file()
    }
    release.write_json(base / "release-manifest.json", {
        "platform": platform,
        "host_commit": commit,
        "client_commit": "b" * 40,
        "version": "0.1.9",
        "release": "Alpha 4",
        "status": "packaged",
        "revision": 289,
        "files": files,
    })
    archive = root / (base.name + release.ARCHIVE_SUFFIX[platform])
    if platform == "linux":
        with tarfile.open(archive, "w:gz") as output:
            output.add(base, arcname=base.name)
    else:
        with zipfile.ZipFile(archive, "w") as output:
            for path in base.rglob("*"):
                if path.is_file():
                    output.write(path, f"{base.name}/{path.relative_to(base).as_posix()}")
    shutil.rmtree(base)
    return archive


class ReleaseInputTests(unittest.TestCase):
    def test_inputs_archive_transports_all_local_roots_without_game_input_digests(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            game_data_roots = {}
            for revision in ("274", "289"):
                engine = root / f"engine-{revision}"
                content = root / f"content-{revision}"
                for directory in (engine, content):
                    directory.mkdir(parents=True)
                    (directory / "value").write_text(directory.name)
                (content / ".git").write_text("gitdir: elsewhere")
                game_data_roots[f"GAME_DATA_{revision}_ENGINE"] = engine
                game_data_roots[f"GAME_DATA_{revision}_CONTENT"] = content
            rs2b0t = root / "rs2b0t"
            (rs2b0t / "src").mkdir(parents=True)
            (rs2b0t / "src/query.ts").write_text("local query")
            snapshot_root = root / "snapshots"
            snapshot = snapshot_root / "snapshot-id"
            snapshot.mkdir(parents=True)
            (snapshot / "versionlist").write_bytes(b"versionlist")
            archive = root / "inputs.tar.gz"

            release.create_inputs_archive(
                game_data_roots, rs2b0t, snapshot_root, "snapshot-id", archive
            )

            with tarfile.open(archive) as source:
                names = {member.name for member in source.getmembers()}
            for revision in ("274", "289"):
                self.assertIn(f"game-data/{revision}/engine/value", names)
                self.assertIn(f"game-data/{revision}/content/value", names)
                self.assertNotIn(f"game-data/{revision}/content/.git", names)
            self.assertIn("rs2b0t/src/query.ts", names)
            self.assertIn("snapshots/snapshot-id/versionlist", names)
            self.assertIn("verified-catalog.txt", names)
            with tarfile.open(archive) as source:
                self.assertEqual(
                    source.extractfile("verified-catalog.txt").read(), b""
                )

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

    def test_clean_checkout_rejects_a_different_head(self):
        requested = "a" * 40
        actual = "b" * 40
        with mock.patch.object(release, "run_git", return_value=actual) as run_git:
            with self.assertRaisesRegex(
                    release.ReleaseError, f"HEAD is {actual}, expected {requested}"):
                release.require_clean_checkout(Path("checkout"), requested, "host")
        run_git.assert_called_once_with(
            Path("checkout"), "rev-parse", "--verify", "HEAD^{commit}"
        )

    def test_prepared_payload_is_reused_without_game_input_digests(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            commit = "a" * 40
            prepared = root / "work" / commit / "prepared"
            prepared.mkdir(parents=True)
            source = prepared / "source.tar.gz"
            inputs = prepared / "inputs.tar.gz"
            payload = prepared / "payload.tar.gz"
            source.write_bytes(b"source")
            inputs.write_bytes(b"local game data")
            payload.write_bytes(b"payload")
            args = argparse.Namespace(
                work_dir=root / "work",
                game_data_274_engine=root / "engine-274",
                game_data_274_content=root / "content-274",
                game_data_289_engine=root / "engine-289",
                game_data_289_content=root / "content-289",
                rs2b0t=root / "rs2b0t",
                snapshot_root=root / "snapshots",
                snapshot_version="snapshot-id",
                client_root=root / "client",
                revision="289",
                jobs=4,
            )
            expect = {
                "schema": 3,
                "host_commit": commit,
                "client_commit": "b" * 40,
                "version": "0.1.9",
                "release": "Alpha 4",
                "revision": 289,
                "features": "default",
                "jobs": 4,
                "verified_catalog": {
                    "sha256": hashlib.sha256(b"").hexdigest(),
                    "bytes": 0,
                    "entries": 0,
                    "catalog_commit": None,
                    "catalog_sha256": None,
                },
                "archives": {
                    "source.tar.gz": {
                        "sha256": release.sha256_file(source),
                        "bytes": source.stat().st_size,
                    },
                    "inputs.tar.gz": {
                        "sha256": release.sha256_file(inputs),
                        "bytes": inputs.stat().st_size,
                    },
                },
            }
            release.write_json(prepared / "expect.json", expect)
            with mock.patch.object(release, "require_committed_tools"), \
                    mock.patch.object(release, "require_clean_checkout"), \
                    mock.patch.object(release, "release_name_at", return_value="Alpha 4"), \
                    mock.patch.object(release, "run_git", return_value="commit"):
                _commit_root, reused, loaded = release.prepare_payload(
                    args, root, commit, "b" * 40, "0.1.9"
                )
            self.assertEqual(reused, payload.resolve())
            self.assertNotIn("inputs", loaded)


class EmbeddedGameDataTests(unittest.TestCase):
    def test_release_refuses_hosted_ci_cfg_even_when_local_inputs_exist(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for revision in ("274", "289"):
                for kind in ("engine", "content"):
                    directory = root / "inputs/game-data" / revision / kind
                    directory.mkdir(parents=True)
                    (directory / "local-source").write_text("present")
            rs2b0t = root / "inputs/rs2b0t"
            rs2b0t.mkdir(parents=True)
            (rs2b0t / "local-query").write_text("present")

            package_id = "path+file:///workspace/crates/api#api@0.1.0"
            messages = (
                {
                    "reason": "compiler-artifact",
                    "package_id": package_id,
                    "target": {"name": "api", "kind": ["lib"]},
                    "features": ["embedded-game-data"],
                },
                {
                    "reason": "build-script-executed",
                    "package_id": package_id,
                    "cfgs": ["no_local_game_data"],
                },
            )
            build_log = root / "build.json"
            build_log.write_text("".join(json.dumps(message) + "\n" for message in messages))

            with self.assertRaisesRegex(release.ReleaseError, "no_local_game_data"):
                release.require_embedded_game_data(build_log)

    def test_release_requires_api_embedded_feature_and_build_script_evidence(self):
        with tempfile.TemporaryDirectory() as temporary:
            build_log = Path(temporary) / "build.json"
            build_log.write_text(json.dumps({
                "reason": "compiler-artifact",
                "package_id": "path+file:///workspace/crates/api#api@0.1.0",
                "target": {"name": "api", "kind": ["lib"]},
                "features": [],
            }) + "\n")
            with self.assertRaisesRegex(release.ReleaseError, "embedded-game-data"):
                release.require_embedded_game_data(build_log)


class ParameterTests(unittest.TestCase):
    def test_all_platform_plan_contains_local_bootstrap_and_transport(self):
        arguments = argparse.Namespace(
            platform="all",
            revision="289",
            linux_host="274bot-builder",
            linux_remote_root="/srv/evidence/A7-1123",
            windows_host=None,
            windows_remote_root="D:/evidence/A7-1123",
            work_dir=None,
        )
        plan = release.render_build_plan(
            arguments,
            "a" * 40,
            "b" * 40,
            "0.1.9",
        )
        encoded = json.dumps(plan)
        self.assertEqual([row["platform"] for row in plan["platforms"]],
                         ["macos", "linux", "windows"])
        self.assertIn("BOT_NAV_BUILD=require", encoded)
        self.assertIn("GIT_DIRTY=0", encoded)
        self.assertIn("-p panel --bin panel-play -p tui --bin tui-play", encoded)
        self.assertIn("windows-ssh.py", encoded)
        self.assertIn("${RELEASE_WINDOWS_HOST}", encoded)
        self.assertIn("${SNAPSHOT_ROOT}/${SNAPSHOT_VERSION}", encoded)
        self.assertIn("tools/local-data/build.py", encoded)
        self.assertIn("GAME_DATA_274_ENGINE", encoded)
        self.assertIn("GAME_DATA_289_CONTENT", encoded)
        self.assertIn("RS2B0T", encoded)
        self.assertIn("embedded-game-data", encoded)
        self.assertIn("no_local_game_data", encoded)
        self.assertNotIn("tree digest", encoded)

    def test_remote_roots_require_absolute_evidence_paths_without_traversal(self):
        self.assertEqual(
            release.validate_remote_root("/srv/evidence/request", "root"),
            "/srv/evidence/request",
        )
        self.assertEqual(
            release.validate_remote_root(
                "D:/evidence/request", "root", windows=True
            ),
            "D:/evidence/request",
        )
        for value in (
            "release/cache",
            "../release",
            "/tmp/../release",
            "release path",
            "release\\path",
            "/",
            "D:/../release",
            "D:/",
            "//server/share",
        ):
            with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                release.validate_remote_root(value, "root", windows=value.startswith("D:"))

        for value in (None, ""):
            with self.subTest(value=value), self.assertRaises(release.ReleaseError):
                release.validate_remote_root(value, "root")

    def test_selected_remote_platforms_require_evidence_roots(self):
        args = argparse.Namespace(
            commit="a" * 40,
            linux_remote_root=None,
            windows_remote_root=None,
        )
        with self.assertRaisesRegex(release.ReleaseError, "--linux-remote-root"):
            release.validate_remote_roots(args, ("linux",))
        with self.assertRaisesRegex(release.ReleaseError, "--windows-remote-root"):
            release.validate_remote_roots(args, ("windows",))

    def test_windows_staging_uses_absolute_evidence_root(self):
        commit = "a" * 40
        args = argparse.Namespace(
            commit=commit,
            windows_remote_root="D:/evidence/request",
        )
        expected = f"D:/evidence/request/{commit}/windows"
        expected_windows = expected.replace("/", "\\")
        with mock.patch.object(release, "windows_transport") as transport:
            staged = release.stage_payload(
                args, "windows", Path("/unused"), Path("/payload.tar.gz")
            )

        self.assertEqual(staged, expected)
        scripts = [
            call.args[2]
            for call in transport.call_args_list
            if call.args[1] == "run"
        ]
        self.assertEqual(len(scripts), 2)
        for script in scripts:
            self.assertIn(
                f"$root = {release.powershell_quote(expected_windows)}",
                script,
            )
            self.assertNotIn("Join-Path $HOME", script)

    def test_packager_map_defaults_use_the_289_generator_source(self):
        with mock.patch.dict(os.environ, {
            "GAME_DATA_289_ENGINE": "/inputs/game-data/289/engine",
            "BOT_NAV_SNAPSHOT_ROOT": "/inputs/snapshots",
            "ENGINE_DIR": "/obsolete/selected/tree",
        }, clear=True):
            self.assertEqual(
                release_package.nav_build_inputs(),
                (
                    Path("/inputs/game-data/289/engine/data/pack/client"),
                    Path("/inputs/snapshots"),
                ),
            )

    def test_windows_transport_has_no_embedded_host_or_key_path(self):
        options = windows_ssh.ssh_options("key-file", "known-hosts", 8)
        self.assertIn("StrictHostKeyChecking=yes", options)
        self.assertIn("UserKnownHostsFile=known-hosts", options)
        self.assertEqual(options[-3:], ["UserKnownHostsFile=known-hosts", "-i", "key-file"])
        decoded = __import__("base64").b64decode(
            windows_ssh.encoded_powershell("python -V")
        ).decode("utf-16-le")
        self.assertIn("$LASTEXITCODE", decoded)
        self.assertIn("$ErrorActionPreference='Continue'", decoded)
        self.assertIn("$PSDefaultParameterValues", decoded)
        self.assertNotIn("$ErrorActionPreference='Stop'", decoded)

    def test_windows_only_environment_does_not_leak_to_macos(self):
        expect = {
            "host_commit": "a" * 40,
            "client_commit": "b" * 40,
            "revision": 289,
            "jobs": 4,
        }
        with mock.patch.dict(os.environ, {
            "RUSTY_V8_ARCHIVE": "windows.lib.gz",
        }):
            mac = release.native_build_environment(
                expect, Path("/inputs"), Path("/target"), "macos"
            )
            windows = release.native_build_environment(
                expect, Path("/inputs"), Path("/target"), "windows", "windows.lib.gz"
            )
        self.assertNotIn("RUSTY_V8_ARCHIVE", mac)
        self.assertEqual(windows["RUSTY_V8_ARCHIVE"], "windows.lib.gz")

    def test_tag_release_rustc_and_powershell_values_are_validated(self):
        release.validate_tag("0.1.9", "0.1.9")
        release.validate_tag("0.1.8.1", "0.1.8")
        release.validate_tag("0.3.0-pre", "0.3.0")
        release.validate_tag("0.1.8-beta", "0.1.8")
        for tag in ("", "../0.3.0", "0.3.0/bad", "0.1.8\u2019;Write-Output nope"):
            with self.subTest(tag=tag), self.assertRaises(release.ReleaseError):
                release.validate_tag(tag, "0.1.8")
        with self.assertRaises(release.ReleaseError):
            release.validate_release_identity(
                {"version": "0.1.9", "release": "Alpha 4"},
                {"version": "0.1.9", "release": "Alpha 3"},
                "0.1.9",
            )
        release.validate_rustc_host("rustc 1.0\nhost: aarch64-apple-darwin\n", "macos")
        with self.assertRaisesRegex(release.ReleaseError, "rustc host"):
            release.validate_rustc_host("host: x86_64-apple-darwin\n", "macos")
        with self.assertRaises(release.ReleaseError):
            release.powershell_quote("safe\u2019; Write-Output nope")


class MacosBuildEnvironmentTests(unittest.TestCase):
    EXPECT = {
        "host_commit": "a" * 40,
        "client_commit": "b" * 40,
        "revision": 289,
        "jobs": 4,
    }
    HOSTILE = {
        "PATH": "/opt/local/bin:/opt/homebrew/bin:/usr/bin:/bin",
        "LIBRARY_PATH": "/opt/local/lib",
        "CPATH": "/opt/local/include",
        "C_INCLUDE_PATH": "/opt/local/include",
        "PKG_CONFIG": "/opt/local/bin/pkg-config",
        "PKG_CONFIG_PATH": "/opt/local/lib/pkgconfig",
        "PKG_CONFIG_PATH_aarch64-apple-darwin": "/opt/local/lib/pkgconfig",
        "DYLD_LIBRARY_PATH": "/opt/local/lib",
        "DYLD_INSERT_LIBRARIES": "/opt/local/lib/libfoo.dylib",
        "CC": "/opt/local/bin/gcc",
        "TARGET_CC": "/opt/local/bin/gcc",
        "CC_aarch64-apple-darwin": "/opt/local/bin/gcc",
        "CFLAGS": "-I/opt/local/include",
        "LDFLAGS": "-L/opt/local/lib",
        "CMAKE_PREFIX_PATH": "/opt/homebrew",
        "OPENSSL_DIR": "/opt/homebrew/opt/openssl@3",
        "HOMEBREW_PREFIX": "/opt/homebrew",
        "BINDGEN_EXTRA_CLANG_ARGS": "-I/opt/local/include",
        "LIBCLANG_PATH": "/opt/local/lib/libclang.dylib",
        "SDKROOT": "/opt/local/sdk",
        "MACOSX_DEPLOYMENT_TARGET": "14.0",
        "RUSTFLAGS": "-L /opt/local/lib",
        "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER": "/opt/local/bin/ld",
        "RUSTC_WRAPPER": "/opt/homebrew/bin/sccache",
        # Toolchain selection and arbitrary future variables a denylist
        # would miss; caller toolchain homes are tested separately.
        "RUSTUP_TOOLCHAIN": "nightly-2099-01-01",
        "CARGO": "/opt/local/bin/cargo-wrapper",
        "CCC_OVERRIDE_OPTIONS": "x-I/opt/local/include",
        "COMPILER_PATH": "/opt/local/bin",
        "OBJCPLUS_INCLUDE_PATH": "/opt/local/include",
        "SOME_FUTURE_LIB_DIR": "/opt/local/lib",
        "EVIL_ARBITRARY_VARIABLE": "/opt/local/lib/libevil.dylib",
        "SHELL": "/opt/local/bin/zsh",
        "SSH_AUTH_SOCK": "/tmp/agent.sock",
        "FPATH": "/opt/homebrew/share/zsh/site-functions",
        "BOT_NAV_ENGINE_DIR": "/old/selected-engine",
        "BOT_NAV_CONTENT_DIR": "/old/selected-content",
        "ENGINE_DIR": "/old/engine",
        "CONTENT_DIR": "/old/content",
        "GAME_DATA_274_ENGINE": "/old/game-data",
        "GAME_DATA_274_CONTENT": "/old/game-content",
        "GAME_DATA_289_ENGINE": "/old/game-data",
        "GAME_DATA_289_CONTENT": "/old/game-content",
        "RS2B0T": "/old/queries",
    }
    # Keys native_build_environment itself pins for every platform.
    WORKER_KEYS = {
        "GIT_COMMIT", "CLIENT_COMMIT", "GIT_DIRTY", "BOT_NAV_REVISION",
        "BOT_NAV_BUILD", "BOT_NAV_SNAPSHOT_ROOT", "RS2B0T",
        "BOT_VERIFIED_CATALOG",
        "GAME_DATA_274_ENGINE", "GAME_DATA_274_CONTENT",
        "GAME_DATA_289_ENGINE", "GAME_DATA_289_CONTENT",
        "CARGO_TARGET_DIR", "CARGO_BUILD_JOBS", "CARGO_INCREMENTAL", "CARGO_HOME",
    }


    def test_macos_build_path_uses_caller_home_or_fallback(self):
        self.assertEqual(
            release.macos_build_path("/Users/builder"),
            "/Users/builder/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        )
        self.assertEqual(
            release.macos_build_path("/isolated", "/caller/cargo"),
            "/caller/cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        )

    def test_macos_allowlist_preserves_caller_toolchain_homes(self):
        source = {
            "HOME": "/isolated",
            "CARGO_HOME": "/caller/cargo",
            "RUSTUP_HOME": "/caller/rustup",
        }
        mac = release.macos_allowlisted_env(source)
        self.assertEqual(mac["CARGO_HOME"], "/caller/cargo")
        self.assertEqual(mac["RUSTUP_HOME"], "/caller/rustup")
        self.assertEqual(
            mac["PATH"],
            release.macos_build_path("/isolated", "/caller/cargo"),
        )
        fallback = release.macos_allowlisted_env({"HOME": "/isolated"})
        self.assertEqual(fallback["PATH"], release.macos_build_path("/isolated"))
        self.assertNotIn("CARGO_HOME", fallback)
        self.assertNotIn("RUSTUP_HOME", fallback)

    def test_macos_environment_is_an_allowlist_from_empty(self):
        parent = {
            **self.HOSTILE,
            "HOME": "/Users/builder",
            "CARGO_HOME": "/Users/builder/.cargo",
            "RUSTUP_HOME": "/Users/builder/.rustup",
            "USER": "builder",
            "LOGNAME": "builder",
            "TMPDIR": "/var/folders/builder/T/",
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "LC_CTYPE": "UTF-8",
            "HTTP_PROXY": "http://proxy.example:3128",
            "https_proxy": "http://proxy.example:3128",
            "DEVELOPER_DIR": "/Library/Developer/CommandLineTools",
        }
        is_dir = lambda path: str(path) == "/Library/Developer/CommandLineTools"
        with mock.patch.dict(os.environ, parent, clear=True), \
                mock.patch.object(Path, "is_dir", is_dir):
            mac = release.native_build_environment(
                self.EXPECT, Path("/inputs"), Path("/target"), "macos"
            )
        # Only the allowlisted keys, the constructed keys, and the keys
        # the worker itself pins survive -- nothing else is inherited.
        self.assertEqual(set(mac), self.WORKER_KEYS | {
            "PATH", "HOME", "MACOSX_DEPLOYMENT_TARGET",
            "USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE",
            "HTTP_PROXY", "https_proxy", "DEVELOPER_DIR",
            "RUSTUP_HOME",
        })
        self.assertEqual(
            mac["PATH"],
            release.macos_build_path("/Users/builder", "/Users/builder/.cargo"),
        )
        self.assertEqual(mac["HOME"], "/Users/builder")
        # The deployment target is pinned from the one constant the
        # manifest line also uses, not inherited from the shell's 14.0.
        self.assertEqual(mac["MACOSX_DEPLOYMENT_TARGET"], "11.0")
        self.assertEqual(
            mac["MACOSX_DEPLOYMENT_TARGET"], release.MACOS_DEPLOYMENT_TARGET
        )
        self.assertEqual(
            release.runtime_requirements("macos"),
            [f"macOS {release.MACOS_DEPLOYMENT_TARGET} or later; Apple Silicon"],
        )
        for name in ("RUSTUP_TOOLCHAIN",
                     "EVIL_ARBITRARY_VARIABLE", "SOME_FUTURE_LIB_DIR"):
            self.assertNotIn(name, mac)
        self.assertEqual(mac["CARGO_HOME"], "/cargo")
        self.assertEqual(mac["RUSTUP_HOME"], "/Users/builder/.rustup")
        self.assertEqual(mac["DEVELOPER_DIR"], "/Library/Developer/CommandLineTools")
        self.assertEqual(mac["CARGO_TARGET_DIR"], "/target")
        self.assertEqual(mac["GIT_DIRTY"], "0")

        for revision in ("274", "289"):
            self.assertEqual(
                mac[f"GAME_DATA_{revision}_ENGINE"],
                f"/inputs/game-data/{revision}/engine",
            )
            self.assertEqual(
                mac[f"GAME_DATA_{revision}_CONTENT"],
                f"/inputs/game-data/{revision}/content",
            )
        self.assertEqual(mac["RS2B0T"], "/inputs/rs2b0t")

    def test_release_cargo_home_is_worker_local_for_every_platform(self):
        for platform in ("macos", "linux", "windows"):
            with self.subTest(platform=platform):
                target = Path("/evidence/request") / platform / "cache" / "target"
                with mock.patch.dict(os.environ, {
                    "HOME": "/Users/builder",
                    "CARGO_HOME": "/Users/builder/.cargo",
                }, clear=True):
                    archive = (
                        "/evidence/request/rusty-v8.tar.gz"
                        if platform == "windows"
                        else None
                    )
                    environment = release.native_build_environment(
                        self.EXPECT,
                        Path("/inputs"),
                        target,
                        platform,
                        rusty_v8_archive=archive,
                    )
                self.assertEqual(
                    environment["CARGO_HOME"], str(target.parent / "cargo")
                )
                self.assertNotEqual(
                    environment["CARGO_HOME"], "/Users/builder/.cargo"
                )

    def test_developer_dir_must_be_an_existing_apple_dir(self):
        with mock.patch.object(Path, "is_dir", lambda path: True):
            self.assertTrue(release.valid_macos_developer_dir(
                "/Library/Developer/CommandLineTools"))
            self.assertTrue(release.valid_macos_developer_dir(
                "/Applications/Xcode.app/Contents/Developer"))
            # Existing is not enough: a non-Apple location is dropped.
            self.assertFalse(release.valid_macos_developer_dir(
                "/opt/local/developer"))
            self.assertFalse(release.valid_macos_developer_dir(
                "/Library/Developer/CommandLineTools/../elsewhere"))
        with mock.patch.object(Path, "is_dir", lambda path: False):
            # The right shape in a place that does not exist is dropped.
            self.assertFalse(release.valid_macos_developer_dir(
                "/Applications/Xcode.app/Contents/Developer"))
        parent = {
            "HOME": "/Users/builder",
            "DEVELOPER_DIR": "/opt/local/developer",
        }
        with mock.patch.dict(os.environ, parent, clear=True), \
                mock.patch.object(Path, "is_dir", lambda path: True):
            mac = release.native_build_environment(
                self.EXPECT, Path("/inputs"), Path("/target"), "macos"
            )
        self.assertNotIn("DEVELOPER_DIR", mac)

    def test_other_platforms_keep_the_inherited_environment(self):
        with mock.patch.dict(os.environ, {**self.HOSTILE, "HOME": "/home/builder"}):
            linux = release.native_build_environment(
                self.EXPECT, Path("/inputs"), Path("/target"), "linux"
            )
        self.assertEqual(
            linux["PATH"],
            "/home/builder/.cargo/bin:" + self.HOSTILE["PATH"],
        )
        self.assertEqual(linux["LIBRARY_PATH"], "/opt/local/lib")
        # The allowlist and deployment pin are macOS-only.
        self.assertEqual(linux["RUSTUP_TOOLCHAIN"], "nightly-2099-01-01")
        self.assertEqual(linux["MACOSX_DEPLOYMENT_TARGET"], "14.0")

        for revision in ("274", "289"):
            self.assertEqual(
                linux[f"GAME_DATA_{revision}_ENGINE"],
                f"/inputs/game-data/{revision}/engine",
            )
            self.assertEqual(
                linux[f"GAME_DATA_{revision}_CONTENT"],
                f"/inputs/game-data/{revision}/content",
            )
        self.assertEqual(linux["RS2B0T"], "/inputs/rs2b0t")
        self.assertEqual(linux["CARGO_HOME"], "/cargo")
        for obsolete in (
            "BOT_NAV_ENGINE_DIR",
            "BOT_NAV_CONTENT_DIR",
            "ENGINE_DIR",
            "CONTENT_DIR",
        ):
            self.assertNotIn(obsolete, linux)


class BuildWorkerTests(unittest.TestCase):
    def test_worker_preserves_mise_bun_shim_path(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            shim_dir = root / "shims"
            shim_dir.mkdir()
            suffix = ".EXE" if os.name == "nt" else ""
            multi_call = root / f"mise{suffix}"
            multi_call.write_bytes(b"multi-call binary")
            multi_call.chmod(0o755)
            shim = shim_dir / f"bun{suffix}"
            try:
                shim.symlink_to(multi_call)
            except (NotImplementedError, OSError) as error:
                self.skipTest(f"file symlinks are unavailable: {error}")
            self.assertTrue(shim.is_symlink())
            self.assertEqual(shim.resolve(), multi_call.resolve())

            if os.name == "nt":
                platform = "windows"
            elif sys.platform == "darwin":
                platform = "macos"
            else:
                platform = "linux"
            expect = {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "revision": 289,
                "jobs": 1,
                "archives": {},
            }
            args = argparse.Namespace(
                worker_root=root,
                commit="a" * 40,
                platform=platform,
                rusty_v8_archive="/unused" if platform == "windows" else None,
            )
            environment = {"PATH": str(shim_dir)}
            if os.name == "nt":
                environment["PATHEXT"] = suffix

            def extract(_archive, destination):
                Path(destination).mkdir(parents=True, exist_ok=True)

            with mock.patch.dict(os.environ, environment), \
                    mock.patch.object(release, "worker_expect", return_value=expect), \
                    mock.patch.object(
                        release,
                        "safe_extract_tar",
                        side_effect=extract,
                    ), \
                    mock.patch.object(
                        release.subprocess,
                        "run",
                        return_value=subprocess.CompletedProcess([], 1),
                    ) as run:
                with self.assertRaisesRegex(
                    release.ReleaseError, "local data bootstrap failed"
                ):
                    release.build_worker(args)

            self.assertEqual(run.call_count, 1)
            self.assertEqual(
                run.call_args.kwargs["env"]["BUN_EXECUTABLE"],
                str(shim),
            )

    @unittest.skipUnless(sys.platform == "darwin", "the macOS package step runs only on macOS")
    def test_macos_package_receives_keychain_only_when_selected(self):
        expect = {
            "host_commit": "a" * 40,
            "client_commit": "b" * 40,
            "revision": 274,
            "jobs": 1,
            "archives": {},
            "version": "0.1.9",
        }

        def extract(_archive, destination):
            Path(destination).mkdir(parents=True, exist_ok=True)

        for label, keychain in (
            ("selected", Path("/test/release.keychain")),
            ("default", None),
        ):
            with self.subTest(keychain=label), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                profile = root / "cache/target/release"
                nav = profile / "nav/274"
                nav.mkdir(parents=True)
                for name in ("panel-play", "tui-play"):
                    (profile / name).write_bytes(name.encode())
                for name in release.NAV_NAMES:
                    (nav / name).write_bytes(name.encode())
                args = argparse.Namespace(
                    worker_root=root,
                    commit="a" * 40,
                    platform="macos",
                    rusty_v8_archive=None,
                    sign_identity="AABBCCDDEEFF",
                    app_profile="rs2b2t",
                    keychain=keychain,
                )
                package_commands = []

                def fake_run(command, *, capture=False, **_kwargs):
                    if command[0] == "rustc":
                        return "rustc 1.98.1\nhost: aarch64-apple-darwin\n"
                    package_commands.append([str(part) for part in command])
                    return ""

                with mock.patch.object(release, "worker_expect", return_value=expect), \
                        mock.patch.object(release, "safe_extract_tar", side_effect=extract), \
                        mock.patch.object(release, "require_embedded_game_data"), \
                        mock.patch.object(release, "run", side_effect=fake_run), \
                        mock.patch.object(
                            release.subprocess, "run",
                            return_value=subprocess.CompletedProcess([], 0),
                        ), \
                        contextlib.redirect_stdout(io.StringIO()):
                    release.build_worker(args)

                self.assertEqual(len(package_commands), 1)
                package = package_commands[0]
                self.assertEqual(Path(package[1]).name, "package.py")
                if keychain is None:
                    self.assertNotIn("--keychain", package)
                else:
                    self.assertIn("--keychain", package)
                    self.assertEqual(package[package.index("--keychain") + 1], str(keychain))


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


def thin_macho_bytes(cputype=0x0100000C, cpusubtype=0, filetype=2):
    """A thin 64-bit little-endian Mach-O header (CPU_TYPE_ARM64,
    plain arm64 subtype, MH_EXECUTE unless told otherwise)."""
    return (
        b"\xcf\xfa\xed\xfe"
        + cputype.to_bytes(4, "little")
        + cpusubtype.to_bytes(4, "little")
        + filetype.to_bytes(4, "little")
        + b"\0" * 16
    )


def fat_macho_bytes(*slices):
    """A fat big-endian Mach-O whose arch entries name `slices`
    ((cputype, cpusubtype) pairs), with one thin header after them."""
    thin = thin_macho_bytes()
    entries = b""
    offset = 8 + 20 * len(slices)
    for cputype, cpusubtype in slices:
        entries += (
            cputype.to_bytes(4, "big") + cpusubtype.to_bytes(4, "big")
            + offset.to_bytes(4, "big") + len(thin).to_bytes(4, "big")
            + b"\0" * 4
        )
    return (
        b"\xca\xfe\xba\xbe" + len(slices).to_bytes(4, "big")
        + entries + thin
    )


class MacosLinkageTests(unittest.TestCase):
    def make_package(self, root):
        base = root / "274bot-0.2.1-macos-arm64"
        (base / "274bot.app/Contents/Frameworks").mkdir(parents=True)
        (base / "274bot.app/Contents/MacOS").mkdir(parents=True)
        (base / "Frameworks").mkdir()
        for relative in release.MACOS_REQUIRED_EXECUTABLES:
            (base / relative).write_bytes(
                thin_macho_bytes(filetype=release.MH_EXECUTE)
            )
        (base / "Frameworks/libfoo.dylib").write_bytes(
            thin_macho_bytes(filetype=6)
        )
        (base / "274bot.app/Contents/Frameworks/libfoo.dylib").write_bytes(
            thin_macho_bytes(filetype=6)
        )
        (base / "notes.txt").write_text("not a binary")
        return base

    def test_otool_parsers_read_libraries_rpaths_and_minos(self):
        self.assertEqual(release.parse_otool_libraries(OTOOL_L), [
            "/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit",
            "/usr/lib/libSystem.B.dylib",
            "/usr/lib/libiconv.2.dylib",
            "@rpath/libfoo.dylib",
            "/opt/local/lib/libbz2.1.0.dylib",
        ])
        self.assertEqual(release.parse_otool_rpaths(OTOOL_LOAD_COMMANDS), [
            "@executable_path/../Frameworks",
            "/opt/local/lib",
        ])
        # A macOS-platform (platform 1) LC_BUILD_VERSION is the floor.
        self.assertEqual(
            release.parse_otool_minimum_os(OTOOL_LOAD_COMMANDS),
            ["11.0"],
        )
        # Legacy LC_VERSION_MIN_MACOSX is the same floor.
        self.assertEqual(
            release.parse_otool_minimum_os(OTOOL_LOAD_COMMANDS_LEGACY),
            ["11.0"],
        )
        # iOS (platform 2) and Mac Catalyst (platform 6) build versions
        # are not macOS floors; the LC_SOURCE_VERSION 'version 0.0'
        # alongside them is not one either.
        self.assertEqual(
            release.parse_otool_minimum_os(OTOOL_LOAD_COMMANDS_IOS_ONLY),
            [],
        )
        self.assertEqual(
            release.parse_otool_minimum_os(
                OTOOL_LOAD_COMMANDS_CATALYST_ONLY),
            [],
        )
        # A Catalyst minos above the floor does not count against a
        # binary whose macOS floor is 11.0; only the macOS one is read.
        self.assertEqual(
            release.parse_otool_minimum_os(
                OTOOL_LOAD_COMMANDS_MACOS_AND_CATALYST),
            ["11.0"],
        )
        # A minos with no platform line does not count (fail closed).
        self.assertEqual(
            release.parse_otool_minimum_os(OTOOL_LOAD_COMMANDS_NO_PLATFORM),
            [],
        )

    def test_system_libraries_are_allowed(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            violations = release.macho_linkage_violations(
                base / "panel-play", base,
                ["/usr/lib/libSystem.B.dylib",
                 "/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit"],
                [],
            )
        self.assertEqual(violations, [])

    def test_package_manager_and_other_libraries_are_named(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            violations = release.macho_linkage_violations(
                base / "panel-play", base,
                ["/opt/local/lib/libbz2.1.0.dylib",
                 "/opt/homebrew/lib/libssl.3.dylib",
                 "/usr/local/lib/libfoo.dylib",
                 # Normalises to /opt/local/...: a raw prefix test on
                 # /usr/lib/ would wave this through as a system library.
                 "/usr/lib/../opt/local/lib/libbz2.1.0.dylib",
                 "/System/Library/../../opt/homebrew/lib/libssl.3.dylib",
                 "libfoo.dylib",
                 "@loader_path/libfoo.dylib"],
                [],
            )
        self.assertEqual(violations, [
            "panel-play: /opt/local/lib/libbz2.1.0.dylib",
            "panel-play: /opt/homebrew/lib/libssl.3.dylib",
            "panel-play: /usr/local/lib/libfoo.dylib",
            "panel-play: /usr/lib/../opt/local/lib/libbz2.1.0.dylib",
            "panel-play: /System/Library/../../opt/homebrew/lib/libssl.3.dylib",
            "panel-play: libfoo.dylib",
            "panel-play: @loader_path/libfoo.dylib",
        ])

    def test_executable_path_expands_against_every_main_executable(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            app_exe = base / "274bot.app/Contents/MacOS/panel-play"
            # @executable_path/../Frameworks resolves from the app
            # bundle executable, but dyld expands @executable_path to
            # the main executable's directory: from the package-root
            # executables the same string escapes the package.
            app_only = release.macho_linkage_violations(
                app_exe, base,
                ["@executable_path/../Frameworks/libfoo.dylib"], [],
            )
            # A reference that resolves from every main executable's
            # directory (root and app bundle alike) is allowed.
            (base / "libevery.dylib").write_bytes(b"lib")
            (base / "274bot.app/Contents/MacOS/libevery.dylib").write_bytes(b"lib")
            everywhere = release.macho_linkage_violations(
                app_exe, base, ["@executable_path/libevery.dylib"], [],
            )
            missing = release.macho_linkage_violations(
                app_exe, base,
                ["@executable_path/../Frameworks/libabsent.dylib"], [],
            )
            escaping = release.macho_linkage_violations(
                base / "panel-play", base,
                ["@executable_path/../../../opt/local/lib/libbz2.dylib"], [],
            )
        self.assertEqual(app_only, [
            "274bot.app/Contents/MacOS/panel-play: "
            "@executable_path/../Frameworks/libfoo.dylib"
        ])
        self.assertEqual(everywhere, [])
        self.assertEqual(len(missing), 1)
        self.assertEqual(len(escaping), 1)

    def test_rpath_must_resolve_inside_the_package(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            binary = base / "panel-play"
            # @loader_path is the referencing binary's own directory, so
            # this is the correct token for "next to this image".
            loader_resolved = release.macho_linkage_violations(
                binary, base, ["@rpath/libfoo.dylib"],
                ["@loader_path/Frameworks"],
            )
            # @executable_path/Frameworks resolves from the root
            # executables but not from 274bot.app/Contents/MacOS, so it
            # must not pass on the strength of the root expansion.
            executable_root_only = release.macho_linkage_violations(
                binary, base, ["@rpath/libfoo.dylib"],
                ["@executable_path/Frameworks"],
            )
            macos_frameworks = base / "274bot.app/Contents/MacOS/Frameworks"
            macos_frameworks.mkdir()
            (macos_frameworks / "libfoo.dylib").write_bytes(b"lib")
            executable_everywhere = release.macho_linkage_violations(
                binary, base, ["@rpath/libfoo.dylib"],
                ["@executable_path/Frameworks"],
            )
            outside = release.macho_linkage_violations(
                binary, base, ["@rpath/libfoo.dylib"], ["/opt/local/lib"],
            )
            no_rpath = release.macho_linkage_violations(
                binary, base, ["@rpath/libfoo.dylib"], [],
            )
            relative = release.macho_linkage_violations(
                binary, base, ["@rpath/libfoo.dylib"], ["Frameworks"],
            )
        self.assertEqual(loader_resolved, [])
        self.assertEqual(executable_root_only, ["panel-play: @rpath/libfoo.dylib"])
        self.assertEqual(executable_everywhere, [])
        self.assertEqual(outside, ["panel-play: @rpath/libfoo.dylib"])
        self.assertEqual(no_rpath, ["panel-play: @rpath/libfoo.dylib"])
        self.assertEqual(relative, ["panel-play: @rpath/libfoo.dylib"])

    def test_nested_dylib_executable_path_escape_is_refused(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            plugin_dir = base / "nested/deep"
            plugin_dir.mkdir(parents=True)
            plugin = plugin_dir / "plugin.dylib"
            plugin.write_bytes(thin_macho_bytes(filetype=6))
            # Planted where the plugin's own directory would take
            # @executable_path/../../opt/local/lib -- the expansion the
            # old check used. From a real main executable (package root)
            # that string leaves the package entirely.
            planted = base / "opt/local/lib"
            planted.mkdir(parents=True)
            (planted / "libbz2.1.0.dylib").write_bytes(b"lib")
            via_rpath = release.macho_linkage_violations(
                plugin, base, ["@rpath/libbz2.1.0.dylib"],
                ["@executable_path/../../opt/local/lib"],
            )
            direct = release.macho_linkage_violations(
                plugin, base,
                ["@executable_path/../../opt/local/lib/libbz2.1.0.dylib"], [],
            )
            # The same plugin reached through @loader_path -- its own
            # directory, whatever main executable loaded it -- passes.
            (plugin_dir / "libnear.dylib").write_bytes(b"lib")
            via_loader = release.macho_linkage_violations(
                plugin, base, ["@rpath/libnear.dylib"], ["@loader_path"],
            )
        self.assertEqual(via_rpath, [
            "nested/deep/plugin.dylib: @rpath/libbz2.1.0.dylib"
        ])
        self.assertEqual(direct, [
            "nested/deep/plugin.dylib: "
            "@executable_path/../../opt/local/lib/libbz2.1.0.dylib"
        ])
        self.assertEqual(via_loader, [])

    def test_macho_filetype_and_main_executable_dirs(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            extra = base / "extra"
            extra.mkdir()
            tool = extra / "tool"
            tool.write_bytes(
                thin_macho_bytes(filetype=release.MH_EXECUTE)
            )
            fat = base / "fat.dylib"
            fat.write_bytes(fat_macho_bytes((0x0100000C, 0), (0x01000007, 3)))
            self.assertEqual(
                release.macho_filetype(tool), release.MH_EXECUTE
            )
            # No per-slice filetypes any more: a fat binary is refused
            # by the architecture rule, so its filetype is never read.
            self.assertIsNone(release.macho_filetype(fat))
            self.assertEqual(
                set(release.macos_main_executable_dirs(base)),
                {base, base / "274bot.app/Contents/MacOS", extra},
            )

    def test_architecture_must_be_thin_arm64(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            binary = base / "panel-play"
            allowed = (
                "only thin arm64 Mach-O is shipped "
                "(macOS target aarch64-apple-darwin)"
            )

            def violations():
                return release.macho_architecture_violations(binary, base)

            # Thin arm64 (subtypes 0 and 1 are plain arm64) is shipped.
            binary.write_bytes(thin_macho_bytes(cpusubtype=0))
            self.assertEqual(violations(), [])
            binary.write_bytes(thin_macho_bytes(cpusubtype=1))
            self.assertEqual(violations(), [])
            # Anything else is refused, naming the binary and what it is.
            binary.write_bytes(
                thin_macho_bytes(cputype=0x01000007, cpusubtype=3))
            self.assertEqual(violations(), [
                f"panel-play: 64-bit x86_64 Mach-O; {allowed}"])
            binary.write_bytes(thin_macho_bytes(cpusubtype=2))
            self.assertEqual(violations(), [
                f"panel-play: 64-bit arm64e Mach-O; {allowed}"])
            # arm64e with capability bits in the top subtype byte.
            binary.write_bytes(thin_macho_bytes(cpusubtype=0x80000002))
            self.assertEqual(violations(), [
                f"panel-play: 64-bit arm64e Mach-O; {allowed}"])
            # A fat binary is refused whatever its slices are, even a
            # single arm64 slice.
            binary.write_bytes(
                fat_macho_bytes((0x0100000C, 0), (0x01000007, 3)))
            self.assertEqual(violations(), [
                "panel-play: fat/universal Mach-O (arm64, x86_64); "
                + allowed])
            binary.write_bytes(fat_macho_bytes((0x0100000C, 0)))
            self.assertEqual(violations(), [
                "panel-play: fat/universal Mach-O (arm64); " + allowed])
            binary.write_bytes(
                fat_macho_bytes((0x0100000C, 2), (0x01000007, 3)))
            self.assertEqual(violations(), [
                "panel-play: fat/universal Mach-O (arm64e, x86_64); "
                + allowed])
            # 32-bit and truncated headers fail closed too.
            binary.write_bytes(
                b"\xce\xfa\xed\xfe" + (12).to_bytes(4, "little")
                + b"\0" * 8 + (2).to_bytes(4, "little") + b"\0" * 12)
            self.assertEqual(violations(), [
                f"panel-play: 32-bit arm Mach-O; {allowed}"])
            binary.write_bytes(b"\xcf\xfa\xed\xfe")
            self.assertEqual(violations(), [
                f"panel-play: truncated Mach-O header; {allowed}"])

    def test_minimum_os_above_the_floor_is_named(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            binary = base / "panel-play"
            above = release.macho_minimum_os_violations(
                binary, base, ["14.0"])
            at_floor = release.macho_minimum_os_violations(
                binary, base, ["11.0"])
            below = release.macho_minimum_os_violations(
                binary, base, ["10.15"])
            missing = release.macho_minimum_os_violations(
                binary, base, [])
        self.assertEqual(above, ["panel-play: minos 14.0 exceeds macOS 11.0"])
        self.assertEqual(at_floor, [])
        self.assertEqual(below, [])
        self.assertEqual(missing, [
            "panel-play: missing minimum macOS version "
            "(no macOS-platform LC_BUILD_VERSION minos or "
            "LC_VERSION_MIN_MACOSX)"
        ])

    def test_minimum_os_counts_only_the_macos_platform(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            binary = base / "panel-play"

            def violations(load_commands):
                return release.macho_minimum_os_violations(
                    binary, base,
                    release.parse_otool_minimum_os(load_commands))

            # A thin arm64 binary whose only build version is for iOS
            # or Mac Catalyst has no macOS floor (the panel-play here
            # passes the architecture rule; the floor is the cause).
            self.assertEqual(violations(OTOOL_LOAD_COMMANDS_IOS_ONLY), [
                "panel-play: missing minimum macOS version "
                "(no macOS-platform LC_BUILD_VERSION minos or "
                "LC_VERSION_MIN_MACOSX)"
            ])
            self.assertEqual(
                violations(OTOOL_LOAD_COMMANDS_CATALYST_ONLY),
                violations(OTOOL_LOAD_COMMANDS_IOS_ONLY),
            )
            # macOS 11.0, the legacy spelling of the same floor, and a
            # macOS 11.0 alongside a Catalyst 14.0 are all allowed.
            self.assertEqual(violations(OTOOL_LOAD_COMMANDS), [])
            self.assertEqual(violations(OTOOL_LOAD_COMMANDS_LEGACY), [])
            self.assertEqual(
                violations(OTOOL_LOAD_COMMANDS_MACOS_AND_CATALYST), []
            )
            self.assertEqual(
                violations(OTOOL_LOAD_COMMANDS_ABOVE_FLOOR),
                ["panel-play: minos 14.0 exceeds macOS 11.0"],
            )

    def test_otool_linkage_requests_the_arm64_slice(self):
        # The linkage tests mock otool_linkage, so lock the argv here:
        # both calls must ask for the arm64 architecture explicitly.
        calls = []

        def fake_run(command, capture=False):
            calls.append([str(part) for part in command])
            if "-L" in command:
                return (
                    "/pkg/panel-play:\n"
                    "\t/usr/lib/libSystem.B.dylib "
                    "(compatibility version 1.0.0, "
                    "current version 1359.0.0)\n"
                )
            return OTOOL_LOAD_COMMANDS

        with mock.patch.object(release, "run", side_effect=fake_run):
            libraries, rpaths, minimum_os = release.otool_linkage(
                Path("/pkg/panel-play")
            )
        self.assertEqual(calls, [
            ["otool", "-arch", "arm64", "-L", "/pkg/panel-play"],
            ["otool", "-arch", "arm64", "-l", "/pkg/panel-play"],
        ])
        self.assertEqual(libraries, ["/usr/lib/libSystem.B.dylib"])
        self.assertEqual(rpaths, [
            "@executable_path/../Frameworks", "/opt/local/lib"])
        self.assertEqual(minimum_os, ["11.0"])

    def test_verify_checks_every_macho_and_names_the_offender(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))

            def linkage(path):
                if path.name == "libfoo.dylib" and "274bot.app" in str(path):
                    return (
                        ["/opt/local/lib/libiconv.2.dylib"], [], ["11.0"],
                    )
                return ["/usr/lib/libSystem.B.dylib"], [], ["11.0"]

            with mock.patch.object(release, "otool_linkage", side_effect=linkage):
                with self.assertRaisesRegex(
                    release.ReleaseError,
                    r"274bot\.app/Contents/Frameworks/libfoo\.dylib: "
                    r"/opt/local/lib/libiconv\.2\.dylib",
                ):
                    release.verify_macos_linkage(base)
                clean = mock.patch.object(
                    release, "otool_linkage",
                    return_value=(
                        ["/usr/lib/libSystem.B.dylib"], [], ["11.0"],
                    ),
                )
                with clean:
                    checked = release.verify_macos_linkage(base)
            self.assertEqual(checked, [
                "274bot.app/Contents/Frameworks/libfoo.dylib",
                "274bot.app/Contents/MacOS/panel-play",
                "Frameworks/libfoo.dylib",
                "panel-play",
                "tui-play",
            ])

    def test_verify_rejects_a_minos_above_the_floor(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))

            def linkage(path):
                minos = (
                    ["14.0"] if path.name == "tui-play" else ["11.0"]
                )
                return ["/usr/lib/libSystem.B.dylib"], [], minos

            with mock.patch.object(release, "otool_linkage", side_effect=linkage):
                with self.assertRaisesRegex(
                    release.ReleaseError,
                    r"tui-play: minos 14\.0 exceeds macOS 11\.0",
                ):
                    release.verify_macos_linkage(base)

    def test_verify_refuses_non_thin_arm64_before_otool(self):
        # The architecture rule reads the Mach-O header itself and the
        # refused binary never reaches otool, so a clean mocked
        # otool_linkage cannot wave a fat, x86_64, or arm64e file in.
        with tempfile.TemporaryDirectory() as temporary:
            base = self.make_package(Path(temporary))
            clean = mock.patch.object(
                release, "otool_linkage",
                return_value=(
                    ["/usr/lib/libSystem.B.dylib"], [], ["11.0"],
                ),
            )
            with clean:
                (base / "tui-play").write_bytes(
                    fat_macho_bytes((0x0100000C, 0), (0x01000007, 3)))
                with self.assertRaisesRegex(
                    release.ReleaseError,
                    r"tui-play: fat/universal Mach-O \(arm64, x86_64\)",
                ):
                    release.verify_macos_linkage(base)
                (base / "tui-play").write_bytes(
                    thin_macho_bytes(cputype=0x01000007, cpusubtype=3))
                with self.assertRaisesRegex(
                    release.ReleaseError,
                    r"tui-play: 64-bit x86_64 Mach-O",
                ):
                    release.verify_macos_linkage(base)
                (base / "tui-play").write_bytes(
                    thin_macho_bytes(cpusubtype=2))
                with self.assertRaisesRegex(
                    release.ReleaseError,
                    r"tui-play: 64-bit arm64e Mach-O",
                ):
                    release.verify_macos_linkage(base)

    def test_verify_requires_the_shipped_executables(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary) / "package"
            base.mkdir()
            (base / "panel-play").write_bytes(b"\xcf\xfa\xed\xfe")
            with self.assertRaisesRegex(release.ReleaseError, "tui-play"):
                release.verify_macos_linkage(base)


class PackageReceiptTests(unittest.TestCase):
    def test_same_build_receipt_accepts_matching_and_rejects_wrong_shipped_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            inputs = root / "input"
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
            receipt = {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "target": "x86_64-unknown-linux-gnu",
                "rustc": "rustc test",
                "features": "default",
                "built_at": "2026-01-01T00:00:00+00:00",
                "files": {
                    name: release_package.digest(path)
                    for name, path in artifacts.items()
                },
            }
            receipt_path = root / "build-receipt.json"
            receipt_path.write_text(json.dumps(receipt))
            metadata = json.dumps({
                "packages": [{"name": "panel", "version": "0.1.9"}],
            })

            for output_name, expected_error in (
                ("matching", None),
                ("wrong-bytes", "artifact does not match build receipt"),
            ):
                with self.subTest(output=output_name):
                    if expected_error:
                        wrong = dict(receipt)
                        wrong["files"] = dict(receipt["files"])
                        wrong["files"]["nav/274/274bot.navpack"] = "0" * 64
                        receipt_path.write_text(json.dumps(wrong))
                    else:
                        receipt_path.write_text(json.dumps(receipt))
                    output = root / output_name
                    arguments = [
                        "package.py",
                        "--platform", "linux",
                        "--input", str(inputs),
                        "--output", str(output),
                        "--build-receipt", str(receipt_path),
                        "--revision", "274",
                    ]
                    stderr = io.StringIO()
                    with mock.patch.object(release_package, "run", return_value=metadata), \
                            mock.patch.object(sys, "argv", arguments), \
                            contextlib.redirect_stdout(io.StringIO()), \
                            contextlib.redirect_stderr(stderr):
                        if expected_error:
                            with self.assertRaises(SystemExit):
                                release_package.main()
                            self.assertIn(expected_error, stderr.getvalue())
                        else:
                            release_package.main()
                            for name, path in artifacts.items():
                                self.assertEqual(
                                    (output / name).read_bytes(), path.read_bytes()
                                )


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

    def test_release_keychain_environment_and_argument(self):
        env_keychain = Path("/test/env.keychain")
        cli_keychain = Path("/test/cli.keychain")
        base = ["build", "--commit", "a" * 40, "--platform", "macos"]
        with mock.patch.dict(os.environ, {"RELEASE_KEYCHAIN": str(env_keychain)}, clear=True):
            self.assertEqual(release.parser().parse_args(base).keychain, env_keychain)
            self.assertEqual(
                release.parser().parse_args(base + ["--keychain", str(cli_keychain)]).keychain,
                cli_keychain,
            )


class ManifestTests(unittest.TestCase):
    def test_finalize_manifest_rehashes_notes_and_package_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / "package"
            package.mkdir()
            (package / "panel-play").write_bytes(b"panel")
            (package / "release-manifest.json").write_text(json.dumps({
                "platform": "linux",
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "files": {},
            }))
            notes = root / "notes.md"
            notes.write_text("release notes\n")

            manifest = release.finalize_manifest(package, "linux", "0.1.9", notes)

            self.assertEqual(manifest["tag"], "0.1.9")
            self.assertEqual(manifest["status"], "packaged")
            self.assertFalse(manifest["notarized"])
            self.assertEqual(set(manifest["files"]), {"panel-play", "RELEASE-NOTES.md"})
            for name, record in manifest["files"].items():
                self.assertEqual(record["sha256"], release.sha256_file(package / name))
                self.assertEqual(record["bytes"], (package / name).stat().st_size)

    def test_release_notes_get_the_credits_footer_once(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            notes = root / "notes.md"
            notes.write_text("## 0.2.0.2\n\n- Fixed things.\n")
            footer = release.NOTES_FOOTER.read_text().strip()

            composed = release.compose_release_notes(notes, root / "out.md").read_text()
            again = release.compose_release_notes(root / "out.md", root / "out.md").read_text()

            self.assertTrue(composed.startswith("## 0.2.0.2\n\n- Fixed things.\n\n"))
            self.assertEqual(composed.count(footer), 1)
            self.assertEqual(again, composed)

    def test_archive_verifier_checks_exact_manifest_membership(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / "274bot-0.1.9-linux-x64"
            package.mkdir()
            payload = package / "payload.txt"
            payload.write_text("bound bytes")
            manifest = {
                "platform": "linux",
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "status": "packaged",
                "revision": 289,
                "files": {
                    "payload.txt": {
                        "sha256": release.sha256_file(payload),
                        "bytes": payload.stat().st_size,
                    }
                },
            }
            (package / "release-manifest.json").write_text(json.dumps(manifest))
            archive = root / "package.tar.gz"
            with tarfile.open(archive, "w:gz") as output:
                output.add(package, arcname=package.name)

            extracted = root / "extracted"
            _base, verified, help_results = release.verify_package_archive(
                archive,
                extracted,
                expected_platform="linux",
                expected_commit="a" * 40,
            )
            self.assertEqual(verified["client_commit"], "b" * 40)
            self.assertEqual(help_results, {})

            shutil.rmtree(extracted)
            (package / "extra.txt").write_text("not listed")
            bad_archive = root / "bad.zip"
            with zipfile.ZipFile(bad_archive, "w") as output:
                for path in package.rglob("*"):
                    if path.is_file():
                        output.write(path, f"{package.name}/{path.relative_to(package).as_posix()}")
            with self.assertRaisesRegex(release.ReleaseError, "membership"):
                release.verify_package_archive(bad_archive, extracted)

    def test_staged_map_catalogue_check_requires_entries_and_searches(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            base = root / "package"
            base.mkdir()
            receipt = {
                "revision": 289,
                "entries": 3406,
                "searches": {"bank": 177, "lum": 4, "Nulo": 1, "Cook": 63},
            }
            with mock.patch.object(release, "run", return_value=json.dumps(receipt)) as run:
                self.assertEqual(release.verify_staged_map_catalogue(base, 289), receipt)
            command = run.call_args.args[0]
            self.assertIn("--example", command)
            self.assertIn("release_map_catalogue", command)
            self.assertIn(base, command)
            self.assertEqual(
                run.call_args.kwargs["cwd"],
                Path(release.__file__).resolve().parents[2],
            )
            self.assertNotEqual(run.call_args.kwargs["env"]["HOME"], str(Path.home()))
            self.assertEqual(run.call_args.kwargs["env"]["BOT_NAV_BUILD"], "skip")
            self.assertEqual(
                run.call_args.kwargs["env"]["TMPDIR"],
                run.call_args.kwargs["env"]["HOME"],
            )

            empty = dict(receipt, entries=0)
            with mock.patch.object(release, "run", return_value=json.dumps(empty)):
                with self.assertRaisesRegex(release.ReleaseError, "no entries"):
                    release.verify_staged_map_catalogue(base, 289)
            missing_search = dict(
                receipt,
                searches=dict(receipt["searches"], Cook=0),
            )
            with mock.patch.object(release, "run", return_value=json.dumps(missing_search)):
                with self.assertRaisesRegex(release.ReleaseError, "Cook"):
                    release.verify_staged_map_catalogue(base, 289)

    def test_worker_leaves_map_check_to_controller(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            base = root / "package"
            base.mkdir()
            args = argparse.Namespace(
                worker_root=root,
                archive=root / "package.tar.gz",
                platform="linux",
                commit="a" * 40,
            )
            manifest = {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "status": "packaged",
                "revision": 289,
                "files": {},
            }
            output = io.StringIO()
            with mock.patch.object(
                    release, "verify_package_archive", return_value=(base, manifest, {})), \
                    mock.patch.object(release, "verify_staged_map_catalogue") as check, \
                    contextlib.redirect_stdout(output):
                release.verify_worker(args)

            check.assert_not_called()
            self.assertNotIn("map_catalogue", json.loads(output.getvalue()))


    def test_worker_rejects_manifest_without_supported_revision(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            base = root / "package"
            base.mkdir()
            args = argparse.Namespace(
                worker_root=root,
                archive=root / "package.tar.gz",
                platform="linux",
                commit="a" * 40,
            )
            manifest = {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "status": "packaged",
                "files": {},
            }
            with mock.patch.object(
                    release, "verify_package_archive", return_value=(base, manifest, {})), \
                    mock.patch.object(release, "verify_staged_map_catalogue") as check:
                with self.assertRaisesRegex(release.ReleaseError, "unsupported release revision"):
                    release.verify_worker(args)
            check.assert_not_called()

    def test_archive_rejects_top_level_extra_duplicate_and_symlink(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / "package"
            package.mkdir()
            (package / "release-manifest.json").write_text(json.dumps({
                "platform": "linux", "host_commit": "a" * 40,
                "client_commit": "b" * 40, "files": {},
            }))
            extra = root / "extra.zip"
            with zipfile.ZipFile(extra, "w") as output:
                output.write(package / "release-manifest.json",
                             "package/release-manifest.json")
                output.writestr("EXTRA.txt", "extra")
            with self.assertRaisesRegex(release.ReleaseError, "exactly one"):
                release.verify_package_archive(extra, root / "extra-out")

            duplicate = root / "duplicate.tar"
            info = tarfile.TarInfo("same")
            info.size = 1
            with tarfile.open(duplicate, "w") as output:
                output.addfile(info, io.BytesIO(b"a"))
                output.addfile(info, io.BytesIO(b"b"))
            with self.assertRaisesRegex(release.ReleaseError, "duplicate"):
                release.safe_tar_members(duplicate)

            linked = root / "linked.tar"
            info = tarfile.TarInfo("link")
            info.type = tarfile.SYMTYPE
            info.linkname = "target"
            with tarfile.open(linked, "w") as output:
                output.addfile(info)
            with self.assertRaisesRegex(release.ReleaseError, "unsupported"):
                release.safe_tar_members(linked)

    def test_manifest_refuses_finder_metadata(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            package = root / "package"
            package.mkdir()
            (package / ".DS_Store").write_bytes(b"local")
            (package / "release-manifest.json").write_text(json.dumps({
                "platform": "linux", "files": {},
            }))
            notes = root / "notes"
            notes.write_text("notes")
            with self.assertRaisesRegex(release.ReleaseError, "forbidden metadata"):
                release.finalize_manifest(package, "linux", "0.1.9", notes)

    def test_checksums_reject_stale_archives_and_tampering(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            name = "274bot-0.1.9-linux-x64.tar.gz"
            candidate = root / name
            candidate.write_bytes(b"candidate")
            stale = root / "274bot-0.1.7-linux-arm64.tar.gz"
            stale.write_bytes(b"stale")
            with self.assertRaisesRegex(release.ReleaseError, "unexpected"):
                release.update_sha256s(root, "0.1.9")
            stale.unlink()
            release.update_sha256s(root, "0.1.9")
            release.verify_sha256s(root, {"linux": candidate})
            candidate.write_bytes(b"tampered")
            with self.assertRaisesRegex(release.ReleaseError, "mismatch"):
                release.verify_sha256s(root, {"linux": candidate})

    def test_nav_package_names_exclude_the_identity_manifest(self):
        self.assertEqual(
            release.NAV_NAMES,
            (
                "274bot.navpack",
                "274bot.navflags",
                "274bot.navreach",
                "274bot.navcanlight",
                "274bot.navpois",
            ),
        )

    def test_retain_cleanup_keeps_only_packages_and_receipts(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            expect = {
                "schema": 3, "host_commit": "a" * 40, "client_commit": "b" * 40,
                "version": "0.1.9", "release": "Alpha 4",
                "verified_catalog": release.verified_catalog_record(b"", {}),
            }
            release.write_json(root / "expect.json", expect)
            package = root / "274bot-0.1.9-linux-x64"
            package.mkdir()
            (root / "linux-build-receipt.json").write_text("{}")
            (root / "source.tar.gz").write_bytes(b"large")
            (root / "inputs").mkdir()
            retained = release.retain_release_outputs(root, "a" * 40, "linux")
            self.assertEqual(
                retained,
                ["274bot-0.1.9-linux-x64", "linux-build-receipt.json"],
            )

    def test_macos_patch_finalize_renames_package_and_reuses_notarization_on_retry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            commit = "a" * 40
            release.write_json(root / "expect.json", {
                "schema": 3, "host_commit": commit, "client_commit": "b" * 40,
                "version": "0.1.9", "release": "Alpha 4",
                "verified_catalog": release.verified_catalog_record(b"", {}),
            })
            package = root / "274bot-0.1.9-macos-arm64"
            (package / "274bot.app").mkdir(parents=True)
            release.write_json(package / "release-manifest.json", {
                "platform": "macos", "version": "0.1.9", "release": "Alpha 4",
                "signed": ["panel-play", "tui-play", "274bot.app"], "files": {},
            })
            notes = root / "notes"
            notes.write_text("notes")
            args = argparse.Namespace(
                worker_root=root, commit=commit, platform="macos",
                release_notes=notes, tag="0.1.9.1", notarization_id=None,
                notary_profile="274bot",
            )
            commands = []

            def fake_run(command, **_kwargs):
                commands.append([str(value) for value in command])
                if "notarytool" in command:
                    return json.dumps({"status": "Accepted", "id": "accepted-id"})
                return ""

            def fake_archive(_base, _platform, destination):
                Path(destination).write_bytes(b"archive")
                return Path(destination)

            with mock.patch.object(release, "run", side_effect=fake_run), \
                    mock.patch.object(release, "create_archive", side_effect=fake_archive), \
                    contextlib.redirect_stdout(io.StringIO()):
                first = release.finalize_worker(args)
                second = release.finalize_worker(args)
            self.assertEqual(first.name, "274bot-0.1.9.1-macos-arm64.zip")
            self.assertEqual(second, first)
            self.assertFalse(package.exists())
            self.assertTrue((root / "274bot-0.1.9.1-macos-arm64" / "274bot.app").is_dir())
            release.write_json(root / "macos-finalize-result.json", {"archive": first.name})
            self.assertIn(
                "274bot-0.1.9.1-macos-arm64",
                release.retain_release_outputs(root, commit, "macos"),
            )
            submissions = [row for row in commands if "notarytool" in row]
            self.assertEqual(len(submissions), 1)
            self.assertEqual(
                (root / "notarization-id.txt").read_text().strip(), "accepted-id"
            )


class ControllerTests(unittest.TestCase):
    def transport_args(self, root, platform="all"):
        return argparse.Namespace(
            commit="a" * 40,
            platform=platform,
            dry_run=False,
            work_dir=root / "work",
            artifact_dir=root / "artifacts",
            release_notes=root / "notes.md",
            tag="0.1.9",
            notary_profile="274bot",
            notarization_id=None,
            worker_root=None,
            linux_host="builder",
            linux_remote_root="/srv/evidence/release",
            linux_identity=None,
            linux_known_hosts=None,
            windows_host="operator@windows",
            windows_remote_root="D:/evidence/release",
            windows_identity=None,
            windows_known_hosts=None,
        )

    def test_finalize_all_sets_local_worker_platform_and_writes_only_three_sums(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            args = self.transport_args(root)
            args.release_notes.write_text("notes")
            prepared = args.work_dir / args.commit / "prepared"
            prepared.mkdir(parents=True)
            expect = {
                "schema": 3, "host_commit": args.commit, "client_commit": "b" * 40,
                "version": "0.1.9", "release": "Alpha 4",
                "verified_catalog": release.verified_catalog_record(b"", {}),
            }
            release.write_json(prepared / "expect.json", expect)
            mac_archive = root / "mac.zip"
            mac_archive.write_bytes(b"mac")
            seen = []

            def fake_finalize(worker):
                seen.append(worker.platform)
                return mac_archive

            def fake_linux_get(_args, _remote, local):
                Path(local).write_bytes(b"linux")

            def fake_windows(_args, action, *values):
                if action == "get":
                    Path(values[1]).write_bytes(b"windows")

            with mock.patch.object(release, "finalize_worker", side_effect=fake_finalize), \
                    mock.patch.object(release, "linux_put"), \
                    mock.patch.object(release, "linux_run"), \
                    mock.patch.object(release, "linux_get", side_effect=fake_linux_get), \
                    mock.patch.object(release, "windows_transport", side_effect=fake_windows), \
                    contextlib.redirect_stdout(io.StringIO()):
                release.finalize_controller(args)

            self.assertEqual(seen, ["macos"])
            rows = (args.artifact_dir / "SHA256SUMS").read_text().splitlines()
            self.assertEqual(len(rows), 3)

    def test_verify_all_checks_each_staged_map_catalogue_on_controller(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            artifacts = root / "artifacts"
            artifacts.mkdir()
            for platform in release.PLATFORMS:
                make_package_archive(artifacts, platform)
            release.update_sha256s(artifacts, "0.1.9")
            args = self.transport_args(root)
            args.artifact_dir = artifacts
            workers = []
            checked_bases = []
            events = []
            receipt = {
                "revision": 289,
                "entries": 3406,
                "searches": {"bank": 177, "lum": 4, "Nulo": 1, "Cook": 63},
            }

            def fake_verify(worker):
                workers.append((worker.platform, worker.worker_root))

            def fake_checkout(repo, commit, label):
                events.append(("checkout", repo, commit, label))

            def fake_map_check(base, revision):
                checked_bases.append(base)
                events.append(("map", base))
                return receipt

            output = io.StringIO()
            with mock.patch.object(release, "verify_worker", side_effect=fake_verify), \
                    mock.patch.object(release, "require_clean_checkout",
                                      side_effect=fake_checkout) as checkout, \
                    mock.patch.object(release, "verify_staged_map_catalogue",
                                      side_effect=fake_map_check) as map_check, \
                    mock.patch.object(release, "linux_run"), \
                    mock.patch.object(release, "linux_put"), \
                    mock.patch.object(release, "windows_transport"), \
                    contextlib.redirect_stdout(output):
                release.verify_controller(args)

            self.assertEqual(
                workers,
                [("macos", Path(tempfile.gettempdir()))],
            )
            self.assertEqual(map_check.call_count, 3)
            self.assertEqual(checkout.call_count, 1)
            self.assertEqual(
                checkout.call_args.args,
                (Path(release.__file__).resolve().parents[2], args.commit, "host"),
            )
            self.assertLess(
                next(i for i, event in enumerate(events) if event[0] == "checkout"),
                next(i for i, event in enumerate(events) if event[0] == "map"),
            )
            for platform in release.PLATFORMS:
                self.assertTrue(any(platform in base.name for base in checked_bases))
            result = json.loads(output.getvalue())
            self.assertEqual(result["verified"], sorted(release.PLATFORMS))
            self.assertEqual(set(result["map_catalogues"]), set(release.PLATFORMS))
            self.assertTrue(
                all(value == {"289": receipt} for value in result["map_catalogues"].values())
            )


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

class VerifiedCatalogTests(unittest.TestCase):
    HOST_COMMIT = "a" * 40
    CARD_NAME = "AIO Teleport"
    SCRIPT_KEY = "AIOTeleport"
    SCENARIO = "aio_teleport"

    @staticmethod
    def catalog_digest(catalog):
        scripts = catalog / "src" / "bot" / "scripts"
        paths = sorted(
            (path for path in scripts.rglob("*") if path.is_file()),
            key=lambda path: path.relative_to(scripts).parts,
        )
        digest = hashlib.sha256()
        total = 0
        for path in paths:
            digest.update(path.relative_to(scripts).as_posix().encode("utf-8"))
            digest.update(b"\0")
            content = path.read_bytes()
            total += len(content)
            digest.update(content)
            digest.update(b"\0")
        return digest.hexdigest(), total, len(paths)

    def make_receipts(self, root, *, candidate_commit=None, revision=289,
                      qualification_status="passed", nightly_result="PASS",
                      source_bound=True, extra_scripts=()):
        candidate_commit = candidate_commit or self.HOST_COMMIT
        repo = root / "source"
        manifest_path = repo / "crates/e2e/fixtures/native-suite/suite-manifest.json"
        manifest_path.parent.mkdir(parents=True)
        manifest = {
            "schema_version": 1,
            "suite_id": "native-suite-test",
            "cases": [{
                "id": self.SCENARIO,
                "kind": "native",
                "script": self.CARD_NAME,
                "script_key": self.SCRIPT_KEY,
                "runner": "core",
                "live": f"script_{self.SCENARIO}",
                "scenario": self.SCENARIO,
                "core_case": self.SCENARIO,
                "pair_case": None,
                "unavailable": None,
            }],
        }
        manifest_bytes = (json.dumps(manifest, separators=(",", ":")) + "\n").encode()
        manifest_path.write_bytes(manifest_bytes)

        catalog = root / "rs2b0t"
        scripts = catalog / "src" / "bot" / "scripts"
        scripts.mkdir(parents=True)
        entry_bytes = b"export const teleport = true;\n"
        entry_path = scripts / self.SCRIPT_KEY / "AIOTeleport.ts"
        entry_path.parent.mkdir()
        entry_path.write_bytes(entry_bytes)
        index = (
            f"import {{ {self.SCRIPT_KEY} }} from './{self.SCRIPT_KEY}/AIOTeleport.js';\n"
            "ScriptRegistry.register({\n"
            f"  name: '{self.CARD_NAME}',\n"
            f"  create: () => new {self.SCRIPT_KEY}(),\n"
            "});\n"
        )
        extra_shas = {}
        for name in extra_scripts:
            extra_bytes = f"export const {name.lower()} = true;\n".encode()
            (scripts / name).mkdir()
            (scripts / name / f"{name}.ts").write_bytes(extra_bytes)
            extra_shas[name] = hashlib.sha256(extra_bytes).hexdigest()
            index += (
                f"import {name} from './{name}/{name}.js';\n"
                f"ScriptRegistry.register({{ name: '{name}', create: () => new {name}() }});\n"
            )
        (scripts / "index.ts").write_text(index)
        subprocess.run(["git", "init", "-q", str(catalog)], check=True)
        subprocess.run(["git", "-C", str(catalog), "add", "."], check=True)
        subprocess.run([
            "git", "-C", str(catalog), "-c", "user.name=Test",
            "-c", "user.email=test@example.invalid", "commit", "-qm", "catalog",
        ], check=True)
        catalog_commit = subprocess.check_output(
            ["git", "-C", str(catalog), "rev-parse", "HEAD"], text=True
        ).strip()
        catalog_sha, catalog_bytes, catalog_files = self.catalog_digest(catalog)
        entry_sha = hashlib.sha256(entry_bytes).hexdigest()
        card = {"name": self.CARD_NAME, "sha256": entry_sha}
        outcome = "PASS" if qualification_status == "passed" else "FAIL"
        scenario_receipt = {
            "scenario": self.SCENARIO,
            "outcome": outcome,
        }
        witness_receipt = {
            "scenario": self.SCENARIO,
            "case": self.SCENARIO,
            "outcome": outcome,
        }
        attempt = {
            "case_id": self.SCENARIO,
            "attempt": 1,
            "status": qualification_status,
            "reason": "",
            "requested_operation": f"core:script_{self.SCENARIO}:budget=720s",
            "completed_operation": f"core:script_{self.SCENARIO}:exit=0:receipts=scenario+catalog_core",
            "command": [],
            "env_keys": [],
            "exit_code": 0 if qualification_status == "passed" else 1,
            "signal": None,
            "log": f"logs/{self.SCENARIO}.log",
            "log_truncated": False,
            "receipts": {
                "scenario": f"PASS: live script_{self.SCENARIO} "
                            f"{json.dumps(scenario_receipt, separators=(',', ':'))}",
                "catalog_core": f"CATALOG_CORE: script_{self.SCENARIO} "
                                f"{json.dumps(witness_receipt, separators=(',', ':'))}",
                "paired_core": None,
                "external": None,
                "shot_lines": 0,
            },
            "captures": [],
            "case_identity": {
                "id": self.SCENARIO,
                "script": self.CARD_NAME,
                "script_key": self.SCRIPT_KEY,
                "scenario": self.SCENARIO,
                "runner": "core",
                "core_case": self.SCENARIO,
                "pair_case": None,
            },
            "started_at": 1,
            "elapsed_ms": 1000,
            "cleanup": None,
        }
        qualification = {
            "schema_version": 1,
            "suite_id": "native-suite-test",
            "identity": {
                "manifest_sha256": hashlib.sha256(manifest_bytes).hexdigest(),
                "host": {
                    "available": True,
                    "commit": candidate_commit,
                    "branch": "release/0.2.9",
                    "dirty": False,
                    "content_sha256": "b" * 64,
                    "note": None,
                },
                "profile": {
                    "revision": str(revision),
                    "catalog": {
                        "target": "rs2b0t/src/bot/scripts",
                        "sha256": catalog_sha,
                        "bytes": catalog_bytes,
                        "files": catalog_files,
                        "note": None,
                    },
                },
            },
            "selection": [self.SCENARIO],
            "attempts": {self.SCENARIO: attempt},
            "finished_at": 2,
        }
        qualification_path = root / "qualification-state.json"
        qualification_path.write_text(json.dumps(qualification))

        row = {
            "cell": self.SCENARIO,
            "result": nightly_result,
            "branch": "release/0.2.9",
            "commit": candidate_commit[:9],
            "platform": "linux-x86_64",
            "frontend": "tui",
            "exit_code": 0 if nightly_result == "PASS" else 1,
            "reason": None,
            "gate": None,
        }
        nightly_receipt = {
            "scenario": self.SCENARIO,
            "outcome": nightly_result,
        }
        if source_bound:
            row["catalog_card"] = card
            nightly_receipt["catalog_card"] = card
        nightly = {
            "job": "main",
            "run": "2026-11-25-release-0.2.9-test",
            "branch": "release/0.2.9",
            "commit": candidate_commit[:9],
            "commit_full": candidate_commit,
            "revision": revision,
            "platform": "linux-x86_64",
            "host": "malbec",
            "catalog_commit": catalog_commit[:9],
            "cells": [row],
            "panel_cells": [],
            "interrupted": False,
            "build": {"ok": True, "ran": True},
        }
        if source_bound:
            nightly["catalog_identity"] = {
                "commit": catalog_commit,
                "clean": True,
                "sha256": catalog_sha,
            }
        nightly_dir = root / "nightly"
        receipt_dir = nightly_dir / "cells" / self.SCENARIO
        receipt_dir.mkdir(parents=True)
        (receipt_dir / "receipt.json").write_text(json.dumps(nightly_receipt))
        nightly_path = nightly_dir / "summary.json"
        nightly_path.write_text(json.dumps(nightly))
        return {
            "candidate_commit": candidate_commit,
            "catalog": catalog,
            "catalog_sha": catalog_sha,
            "catalog_commit": catalog_commit,
            "entry_sha": entry_sha,
            "extra_shas": extra_shas,
            "manifest": manifest_path,
            "nightly": nightly_path,
            "qualification": qualification_path,
            "repo": repo,
            "revision": revision,
        }

    def test_qualification_nightly_overlap_is_embedded_for_every_worker(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root)

            verified = release.derive_verified_catalog(
                fixture["qualification"],
                fixture["nightly"],
                fixture["repo"],
                fixture["catalog"],
                fixture["candidate_commit"],
                fixture["revision"],
            )[0]

            expected = (
                f"{fixture['entry_sha']}\t{self.CARD_NAME}\t{fixture['catalog_commit'][:8]}\n"
            ).encode("utf-8")
            self.assertEqual(verified, expected)
            game_data = {}
            for revision in ("274", "289"):
                for kind in ("engine", "content"):
                    directory = root / f"{revision}-{kind}"
                    directory.mkdir()
                    (directory / "input").write_text("local")
                    game_data[f"GAME_DATA_{revision}_{kind.upper()}"] = directory
            inputs_archive = root / "inputs.tar.gz"
            release.create_inputs_archive(
                game_data,
                fixture["catalog"],
                None,
                None,
                inputs_archive,
                verified_catalog=verified,
            )
            inputs = root / "inputs"
            release.safe_extract_tar(inputs_archive, inputs)
            record = {
                "sha256": hashlib.sha256(verified).hexdigest(),
                "bytes": len(verified),
                "entries": 1,
                "catalog_commit": fixture["catalog_commit"],
                "catalog_sha256": fixture["catalog_sha"],
            }
            expect = {
                "host_commit": fixture["candidate_commit"],
                "client_commit": "c" * 40,
                "revision": fixture["revision"],
                "jobs": 2,
                "verified_catalog": record,
            }
            for platform in ("macos", "linux", "windows"):
                with self.subTest(platform=platform):
                    environment = release.native_build_environment(
                        expect, inputs, root / platform / "target", platform,
                        rusty_v8_archive="v8.tar.gz" if platform == "windows" else None,
                    )
                    self.assertEqual(environment["BOT_VERIFIED_CATALOG"], expected.decode())

    def test_qualification_only_variant_does_not_negate_shared_pass(self):
        with tempfile.TemporaryDirectory() as temporary:
            fixture = self.make_receipts(Path(temporary))
            variant = "aio_teleport_falador"
            manifest = json.loads(fixture["manifest"].read_text())
            manifest["cases"].append({
                **manifest["cases"][0], "id": variant, "live": f"script_{variant}",
                "scenario": variant, "core_case": variant,
            })
            manifest_bytes = json.dumps(manifest).encode()
            fixture["manifest"].write_bytes(manifest_bytes)
            qualification = json.loads(fixture["qualification"].read_text())
            qualification["identity"]["manifest_sha256"] = hashlib.sha256(
                manifest_bytes
            ).hexdigest()
            qualification["selection"].append(variant)
            source_attempt = qualification["attempts"][self.SCENARIO]
            qualification["attempts"][variant] = json.loads(
                json.dumps(source_attempt).replace(self.SCENARIO, variant)
            )
            fixture["qualification"].write_text(json.dumps(qualification))

            verified, _ = release.derive_verified_catalog(
                fixture["qualification"], fixture["nightly"], fixture["repo"],
                fixture["catalog"], fixture["candidate_commit"], fixture["revision"],
            )

            self.assertEqual(
                verified,
                f"{fixture['entry_sha']}\t{self.CARD_NAME}\t{fixture['catalog_commit'][:8]}\n"
                .encode(),
            )

    def test_nightly_card_sha256_must_match_source_entry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root)
            wrong_sha = "f" * 64

            nightly = json.loads(fixture["nightly"].read_text())
            nightly["cells"][0]["catalog_card"]["sha256"] = wrong_sha
            fixture["nightly"].write_text(json.dumps(nightly))
            receipt_path = (
                fixture["nightly"].parent / "cells" / self.SCENARIO / "receipt.json"
            )
            receipt = json.loads(receipt_path.read_text())
            receipt["catalog_card"]["sha256"] = wrong_sha
            receipt_path.write_text(json.dumps(receipt))

            verified = release.derive_verified_catalog(
                fixture["qualification"],
                fixture["nightly"],
                fixture["repo"],
                fixture["catalog"],
                fixture["candidate_commit"],
                fixture["revision"],
            )[0]

            self.assertEqual(verified, b"")

    def test_unbound_current_nightly_schema_emits_empty_list(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root, source_bound=False)

            verified = release.derive_verified_catalog(
                fixture["qualification"],
                fixture["nightly"],
                fixture["repo"],
                fixture["catalog"],
                fixture["candidate_commit"],
                fixture["revision"],
            )[0]

            self.assertEqual(verified, b"")

    def test_candidate_or_revision_mismatch_emits_empty_list(self):
        for candidate_commit, revision in (("d" * 40, 289), (self.HOST_COMMIT, 274)):
            with self.subTest(candidate_commit=candidate_commit, revision=revision):
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    fixture = self.make_receipts(root)

                    verified = release.derive_verified_catalog(
                        fixture["qualification"],
                        fixture["nightly"],
                        fixture["repo"],
                        fixture["catalog"],
                        candidate_commit,
                        revision,
                    )[0]

                    self.assertEqual(verified, b"")

    def test_failed_qualification_or_nightly_cell_is_not_verified(self):
        for fixture_options in (
            {"qualification_status": "failed"},
            {"nightly_result": "FAIL"},
        ):
            with self.subTest(fixture_options=fixture_options):
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    fixture = self.make_receipts(root, **fixture_options)

                    verified, _identity = release.derive_verified_catalog(
                        fixture["qualification"],
                        fixture["nightly"],
                        fixture["repo"],
                        fixture["catalog"],
                        fixture["candidate_commit"],
                        fixture["revision"],
                    )

                    self.assertEqual(verified, b"")

    @staticmethod
    def upstream_case(case_id, family, verdict="PASS", eligibility="adopted"):
        return {
            "id": case_id,
            "path": f"e2e/{case_id}.ts",
            "family": family,
            "eligibility": eligibility,
            "gate_class": "non-gating",
            "verdict": verdict,
            "reason": "",
        }

    def write_upstream_verdict(self, root, fixture, rows, *, manifest=None, **overrides):
        """Write the verdict and the host's upstream case manifest; the
        manifest lists exactly `rows` unless `manifest` names its cases."""
        cases = [
            {"id": case["id"], "family": case["family"], "eligibility": case["eligibility"]}
            for case in (rows if manifest is None else manifest)
        ]
        manifest_path = fixture["repo"] / "tools/live-map/upstream-cases.json"
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps({"pin": "2" * 40, "cases": cases}))
        verdict = {
            "pin": "2" * 40,
            "abi_pin": fixture["catalog_commit"],
            "catalog_commit": fixture["catalog_commit"],
            "host_commit": fixture["candidate_commit"],
            "results": rows,
            **overrides,
        }
        verdict = {key: value for key, value in verdict.items() if value is not None}
        path = root / "upstream" / "verdict.json"
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps(verdict))
        return path

    def derive_with_upstream(self, fixture, upstream, *, legacy=True):
        return release.derive_verified_catalog(
            fixture["qualification"] if legacy else None,
            fixture["nightly"] if legacy else None,
            fixture["repo"],
            fixture["catalog"],
            fixture["candidate_commit"],
            fixture["revision"],
            upstream_e2e_path=upstream,
        )[0]

    def test_upstream_e2e_pass_verifies_catalog_script_families_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root, extra_scripts=("Woodcutter",))
            upstream = self.write_upstream_verdict(root, fixture, [
                self.upstream_case("woodcutter-oak-live", "Woodcutter"),
                self.upstream_case("woodcutter-willow-live", "Woodcutter"),
                self.upstream_case("jive-kq-live", "Jive"),
                self.upstream_case("random-events-live", "RandomEvents"),
                self.upstream_case("nav-gate-live", "nav", "UNSUPPORTED", "excluded"),
            ])

            verified = self.derive_with_upstream(fixture, upstream, legacy=False)

            self.assertEqual(
                verified,
                f"{fixture['extra_shas']['Woodcutter']}\tWoodcutter\t"
                f"{fixture['catalog_commit'][:8]}\n".encode(),
            )

    def test_upstream_e2e_passes_join_the_qualification_overlap(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root, extra_scripts=("Woodcutter",))
            upstream = self.write_upstream_verdict(root, fixture, [
                self.upstream_case("woodcutter-oak-live", "Woodcutter"),
                self.upstream_case("aio-teleport-gate-live", self.CARD_NAME,
                                   "UNSUPPORTED", "excluded"),
            ])

            verified = self.derive_with_upstream(fixture, upstream)

            short = fixture["catalog_commit"][:8]
            self.assertEqual(
                verified,
                (f"{fixture['entry_sha']}\t{self.CARD_NAME}\t{short}\n"
                 f"{fixture['extra_shas']['Woodcutter']}\tWoodcutter\t{short}\n").encode(),
            )
            self.assertEqual(len(release.validate_verified_catalog(verified)), 2)

    def test_any_upstream_e2e_failure_excludes_the_family_from_both_sources(self):
        failing = {
            "adopted case failed": [self.upstream_case("aio-live", self.CARD_NAME, "FAIL")],
            "adopted case unsupported": [
                self.upstream_case("aio-live", self.CARD_NAME, "UNSUPPORTED"),
            ],
            "one of two adopted cases failed": [
                self.upstream_case("aio-live", self.CARD_NAME),
                self.upstream_case("aio-bank-live", self.CARD_NAME, "FAIL"),
            ],
            "excluded case failed": [
                self.upstream_case("aio-live", self.CARD_NAME),
                self.upstream_case("aio-gate-live", self.CARD_NAME, "FAIL", "excluded"),
            ],
        }
        for label, results in failing.items():
            with self.subTest(label):
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    fixture = self.make_receipts(root)
                    upstream = self.write_upstream_verdict(root, fixture, results)

                    self.assertEqual(self.derive_with_upstream(fixture, upstream), b"")

    def test_upstream_e2e_verdict_must_bind_to_candidate_and_catalog_checkout(self):
        cases = {
            "host commit": {"host_commit": "d" * 40},
            "catalog commit": {"catalog_commit": "e" * 40},
            "pinned abi commit": {"catalog_commit": None, "abi_pin": "e" * 40},
            "malformed results": {"results": [{"id": "woodcutter-oak-live"}]},
        }
        for label, overrides in cases.items():
            with self.subTest(label):
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    fixture = self.make_receipts(root, extra_scripts=("Woodcutter",))
                    upstream = self.write_upstream_verdict(root, fixture, [
                        self.upstream_case("woodcutter-oak-live", "Woodcutter"),
                    ], **overrides)

                    # Unbound upstream evidence leaves every entry unverified.
                    self.assertEqual(self.derive_with_upstream(fixture, upstream), b"")

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root, extra_scripts=("Woodcutter",))
            upstream = self.write_upstream_verdict(root, fixture, [
                self.upstream_case("woodcutter-oak-live", "Woodcutter"),
            ], catalog_commit=None)

            # A pinned verdict without catalog_commit binds through abi_pin.
            self.assertIn(
                b"\tWoodcutter\t", self.derive_with_upstream(fixture, upstream, legacy=False)
            )

    def test_upstream_e2e_partial_run_does_not_verify_the_family(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fixture = self.make_receipts(root, extra_scripts=("HillGiant",))
            first = self.upstream_case("hill-giant-bones-live", "HillGiant")
            second = self.upstream_case("hill-giant-bank-live", "HillGiant")
            upstream = self.write_upstream_verdict(
                root, fixture, [first], manifest=[first, second]
            )

            # Only 1 of HillGiant's 2 adopted cases ran (UEP_CASES subset).
            self.assertEqual(self.derive_with_upstream(fixture, upstream, legacy=False), b"")

            upstream = self.write_upstream_verdict(
                root, fixture, [first, second], manifest=[first, second]
            )
            self.assertEqual(
                self.derive_with_upstream(fixture, upstream, legacy=False),
                f"{fixture['extra_shas']['HillGiant']}\tHillGiant\t"
                f"{fixture['catalog_commit'][:8]}\n".encode(),
            )

    def test_upstream_e2e_case_outside_the_manifest_does_not_verify(self):
        woodcutter = self.upstream_case("woodcutter-oak-live", "Woodcutter")
        manifests = {
            "unknown case id": [self.upstream_case("woodcutter-willow-live", "Woodcutter")],
            "mismatched family": [self.upstream_case("woodcutter-oak-live", "Fisher")],
            "mismatched eligibility": [
                self.upstream_case("woodcutter-oak-live", "Woodcutter", eligibility="excluded"),
            ],
        }
        for label, manifest in manifests.items():
            with self.subTest(label):
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    fixture = self.make_receipts(root, extra_scripts=("Woodcutter",))
                    upstream = self.write_upstream_verdict(
                        root, fixture, [woodcutter], manifest=manifest
                    )

                    self.assertEqual(self.derive_with_upstream(fixture, upstream), b"")

    def test_build_accepts_an_upstream_e2e_verdict(self):
        args = release.parser().parse_args([
            "build", "--commit", self.HOST_COMMIT, "--platform", "macos",
            "--upstream-e2e-verdict", "evidence/verdict.json",
        ])
        self.assertEqual(args.upstream_e2e_verdict, Path("evidence/verdict.json"))

    def test_verified_catalog_accepts_two_and_three_column_rows(self):
        sha = "a" * 64
        rows = release.validate_verified_catalog(
            f"{sha}\tAlpha\n{sha}\tBravo\tae56ccc\n{sha}\tCharlie\t{'b' * 40}\n".encode()
        )
        self.assertEqual(rows, [
            (sha, "Alpha", None),
            (sha, "Bravo", "ae56ccc"),
            (sha, "Charlie", "b" * 40),
        ])
        for row in (
            f"{sha}\tAlpha\t\n",
            f"{sha}\tAlpha\tae56cc\n",
            f"{sha}\tAlpha\t{'b' * 41}\n",
            f"{sha}\tAlpha\tAE56CCC9\n",
            f"{sha}\tAlpha\tae56cczz\n",
            f"{sha}\tAlpha\tae56ccc9\textra\n",
            f"{sha}\t\tae56ccc9\n",
        ):
            with self.subTest(row=row):
                with self.assertRaises(release.ReleaseError):
                    release.validate_verified_catalog(row.encode())


class Revision377BundlingTests(unittest.TestCase):
    def test_inputs_archive_bundles_377_alongside_274_and_289(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            game_data_roots = {}
            for revision in ("274", "289", "377"):
                engine = root / f"engine-{revision}"
                content = root / f"content-{revision}"
                for directory in (engine, content):
                    directory.mkdir(parents=True)
                    (directory / "value").write_text(directory.name)
                (content / ".git").write_text("gitdir: elsewhere")
                game_data_roots[f"GAME_DATA_{revision}_ENGINE"] = engine
                game_data_roots[f"GAME_DATA_{revision}_CONTENT"] = content
            rs2b0t = root / "rs2b0t"
            (rs2b0t / "src").mkdir(parents=True)
            (rs2b0t / "src/query.ts").write_text("local query")
            archive = root / "inputs-377.tar.gz"

            release.create_inputs_archive(game_data_roots, rs2b0t, None, None, archive)

            with tarfile.open(archive) as source:
                names = {member.name for member in source.getmembers()}
            for revision in ("274", "289", "377"):
                self.assertIn(f"game-data/{revision}/engine/value", names)
                self.assertIn(f"game-data/{revision}/content/value", names)
                self.assertNotIn(f"game-data/{revision}/content/.git", names)

            # Providing only one half of the 377 pair fails closed.
            incomplete = dict(game_data_roots)
            incomplete.pop("GAME_DATA_377_CONTENT")
            with self.assertRaisesRegex(release.ReleaseError, "GAME_DATA_377_ENGINE"):
                release.create_inputs_archive(incomplete, rs2b0t, None, None, root / "bad.tar.gz")

    def test_native_build_environment_exports_377_when_bundled(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for revision in ("274", "289", "377"):
                (root / f"game-data/{revision}/engine").mkdir(parents=True)
                (root / f"game-data/{revision}/content").mkdir(parents=True)
            expect = {
                "host_commit": "a" * 40,
                "client_commit": "b" * 40,
                "revision": 289,
                "jobs": 4,
                "bundle_377": True,
            }
            env = release.native_build_environment(expect, root, root / "target", "linux")
            self.assertEqual(env["GAME_DATA_377_ENGINE"], str(root / "game-data/377/engine"))
            self.assertEqual(env["GAME_DATA_377_CONTENT"], str(root / "game-data/377/content"))
            self.assertEqual(env["BOT_NAV_EXTRA_REVISIONS"], "377")

            expect_standalone = dict(expect, revision=377)
            env_377 = release.native_build_environment(
                expect_standalone, root, root / "target", "linux"
            )
            self.assertEqual(env_377["BOT_NAV_REVISION"], "377")
            self.assertNotIn("BOT_NAV_EXTRA_REVISIONS", env_377)
    def test_require_embedded_game_data_enforces_377_when_requested(self):
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / "build.log"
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
                    "cfgs": ["no_local_game_data_377"],
                },
            ]
            log.write_text("\n".join(json.dumps(r) for r in rows) + "\n")
            release.require_embedded_game_data(log, require_377=False)
            with self.assertRaisesRegex(release.ReleaseError, "no_local_game_data_377"):
                release.require_embedded_game_data(log, require_377=True)

            rows[1]["cfgs"] = []
            log.write_text("\n".join(json.dumps(r) for r in rows) + "\n")
            release.require_embedded_game_data(log, require_377=True)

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

    def test_staged_map_revisions_and_verify_377_catalogue(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary) / "pkg"
            (base / "map/289").mkdir(parents=True)
            (base / "map/377").mkdir(parents=True)
            self.assertEqual(release.staged_map_revisions(base, 289), [289, 377])
            self.assertEqual(release.staged_map_revisions(base, 274), [289, 377])
            empty_274 = Path(temporary) / "pkg-274"
            empty_274.mkdir()
            self.assertEqual(release.staged_map_revisions(empty_274, 274), [])
            # Mapless primary-377 packages must not require a missing 377 map bundle,
            # while a manifest declaring map_catalogue or extra_map_bundles fails closed.
            empty_377 = Path(temporary) / "pkg-377-mapless"
            empty_377.mkdir()
            self.assertEqual(release.staged_map_revisions(empty_377, 377, {"revision": 377}), [])
            self.assertEqual(
                release.staged_map_revisions(empty_377, 377, {"revision": 377, "map_catalogue": {"key": "k"}}),
                [377],
            )
            self.assertEqual(
                release.staged_map_revisions(empty_274, 274, {"revision": 274, "extra_map_bundles": {"377": {}}}),
                [377],
            )
            receipt = {
                "revision": 377,
                "entries": 978,
                "searches": {"bank": 125, "lum": 4, "Nulo": 1, "Cook": 60},
            }
            with mock.patch.object(release, "run", return_value=json.dumps(receipt)) as run:
                self.assertEqual(release.verify_staged_map_catalogue(base, 377), receipt)
            command = run.call_args.args[0]
            self.assertIn("--revision", command)
            self.assertEqual(command[command.index("--revision") + 1], "377")


if __name__ == "__main__":
    unittest.main()
