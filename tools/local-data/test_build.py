import contextlib
import hashlib
import importlib.util
import io
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("build.py")
spec = importlib.util.spec_from_file_location("local_data_build", SCRIPT)
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
cache = build.cache


class BuildWrapperTests(unittest.TestCase):
    def test_local_bootstrap_runs_real_stages_and_crossings_in_order(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            engine_274 = root / "engine-274"
            engine_289 = root / "engine-289"
            content_274 = root / "content-274"
            content_289 = root / "content-289"
            environment = {
                "CARGO_TARGET_DIR": str(root / "cargo-target"),
                "GAME_DATA_274_ENGINE": str(engine_274),
                "GAME_DATA_274_CONTENT": str(content_274),
                "GAME_DATA_289_ENGINE": str(engine_289),
                "GAME_DATA_289_CONTENT": str(content_289),
            }
            commands = []
            for revision in build.REVISIONS:
                directory = root / "target/local-data/nav" / revision
                directory.mkdir(parents=True)
                for ext in ("navreach", "navcanlight", "navpois"):
                    (directory / f"274bot.{ext}").write_bytes(b"old bake")

            def fake_run(command, *, cwd, env):
                commands.append((command, Path(cwd), dict(env)))
                if "--export-crossings" in command:
                    output = Path(command[command.index("--out") + 1])
                    output.parent.mkdir(parents=True, exist_ok=True)
                    output.write_text(json.dumps({
                        "schema": 3,
                        "crossings": [],
                        "identical_edge_groups": [],
                    }))
                elif str(command[0]).endswith("nav-pack"):
                    output = Path(command[command.index("--out") + 1])
                    output.parent.mkdir(parents=True, exist_ok=True)
                    output.write_bytes(b"pack")
                    Path(command[command.index("--flags-out") + 1]).write_bytes(b"flags")

            build.build_local_data(root, environment, runner=fake_run, windows=False)

            self.assertEqual(len(commands), 6)
            self.assertEqual(commands[0][0], [
                "bun", "tools/game-data/generate.ts", "--stage", "1",
            ])
            self.assertEqual(commands[1][0], [
                "cargo", "build", "--locked", "--release", "-p", "nav-bake",
            ])
            self.assertNotIn("--workspace", commands[1][0])
            self.assertIn("--revision", commands[2][0])
            self.assertEqual(commands[2][0][commands[2][0].index("--revision") + 1], "274")
            self.assertEqual(commands[3][0][commands[3][0].index("--revision") + 1], "289")
            self.assertEqual(
                commands[2][0][commands[2][0].index("--cache") + 1],
                str(engine_274 / "data/pack/client"),
            )
            self.assertEqual(
                commands[2][0][commands[2][0].index("--engine") + 1],
                str(engine_274),
            )
            self.assertEqual(
                commands[3][0][commands[3][0].index("--engine") + 1],
                str(engine_289),
            )
            export = commands[4][0]
            self.assertEqual(export[export.index("--export-crossings") + 1], str(
                root / "target/local-data/nav/289/274bot.navpack"
            ))
            self.assertEqual(commands[5][0], [
                "bun", "tools/game-data/generate.ts", "--stage", "2", "--revision", "289",
            ])
            self.assertEqual(
                commands[5][2]["GAME_DATA_289_PREREQ_CROSSINGS"],
                str(root / "target/local-data/prereq-crossings-289.json"),
            )
            self.assertNotIn("GAME_DATA_289_PREREQ_CROSSINGS", environment)
            # A rebake into an existing output directory leaves just the two
            # current artifacts, not stale sibling payloads from the old pack.
            for revision in build.REVISIONS:
                output_dir = root / "target/local-data/nav" / revision
                self.assertEqual(
                    {path.name for path in output_dir.iterdir()},
                    {"274bot.navpack", "274bot.navflags"},
                )

    def test_bootstrap_uses_resolved_bun_without_expanding_cargo_path(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            environment = {
                "BUN_EXECUTABLE": str(root / "tools with spaces/bun"),
                "PATH": "/restricted/cargo-and-system",
            }
            for revision in build.REVISIONS:
                environment[f"GAME_DATA_{revision}_ENGINE"] = str(root / revision)
                environment[f"GAME_DATA_{revision}_CONTENT"] = str(root / revision)
                output = root / "target/local-data/nav" / revision
                output.mkdir(parents=True)
                for name in build.NAV_NAMES:
                    (output / name).write_bytes(b"fixture")
            commands = []
            build.build_local_data(
                root,
                environment,
                runner=lambda command, **kwargs: commands.append((command, kwargs["env"])),
            )
            for index in (0, 5):
                self.assertEqual(commands[index][0][0], environment["BUN_EXECUTABLE"])
            self.assertEqual(commands[1][0][0], "cargo")
            for _, command_environment in commands:
                self.assertEqual(command_environment["PATH"], "/restricted/cargo-and-system")

    def test_skip_does_not_run_or_stage_local_data(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            commands = []

            build.build_local_data(
                root,
                {"BOT_NAV_BUILD": "skip"},
                runner=lambda command, **kwargs: commands.append(command),
                windows=False,
            )

            self.assertEqual(commands, [])
            self.assertFalse((root / "target/local-data").exists())

    def test_nav_pack_binary_uses_native_windows_extension(self):
        self.assertEqual(
            build.nav_pack_binary(Path("target"), windows=True),
            Path("target/release/nav-pack.exe"),
        )
        self.assertEqual(
            build.nav_pack_binary(Path("target"), windows=False),
            Path("target/release/nav-pack"),
        )

    def test_local_bootstrap_generates_and_bakes_377_when_roots_are_provided(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            environment = {
                "GAME_DATA_274_ENGINE": str(root / "engine-274"),
                "GAME_DATA_274_CONTENT": str(root / "content-274"),
                "GAME_DATA_289_ENGINE": str(root / "engine-289"),
                "GAME_DATA_289_CONTENT": str(root / "content-289"),
                "GAME_DATA_377_ENGINE": str(root / "engine-377"),
                "GAME_DATA_377_CONTENT": str(root / "content-377"),
                "CARGO_TARGET_DIR": str(root / "target"),
            }
            # A complete 377 engine root carries data/pack/server/obj.dat;
            # without it selected_revisions would skip 377 (see the skip tests).
            obj_dat = root / "engine-377/data/pack/server/obj.dat"
            obj_dat.parent.mkdir(parents=True)
            obj_dat.write_bytes(b"obj")
            commands = []

            def fake_run(command, *, cwd, env):
                commands.append((command, Path(cwd), dict(env)))
                if "--out" in command and "--export-crossings" not in command:
                    output = Path(command[command.index("--out") + 1])
                    output.parent.mkdir(parents=True, exist_ok=True)
                    for name in build.NAV_NAMES:
                        (output.parent / name).write_bytes(name.encode())

            build.build_local_data(root, environment, runner=fake_run, windows=False)

            self.assertEqual(len(commands), 8)
            self.assertEqual(commands[0][0], [
                "bun", "tools/game-data/generate.ts", "--stage", "1",
            ])
            self.assertEqual(commands[1][0], [
                "bun", "tools/game-data/generate.ts", "--stage", "1", "--revision", "377",
            ])
            self.assertEqual(commands[2][0], [
                "cargo", "build", "--locked", "--release", "-p", "nav-bake",
            ])
            bake_377 = commands[5][0]
            self.assertEqual(bake_377[bake_377.index("--revision") + 1], "377")
            self.assertEqual(
                bake_377[bake_377.index("--server-loc-dat") + 1],
                str(root / "engine-377/data/pack/server/loc.dat"),
            )
            for rev in ("274", "289", "377"):
                for name in build.NAV_NAMES:
                    self.assertTrue((root / "target/local-data/nav" / rev / name).is_file())

            incomplete = dict(environment)
            incomplete.pop("GAME_DATA_377_CONTENT")
            with self.assertRaisesRegex(ValueError, "GAME_DATA_377_ENGINE"):
                build.build_local_data(root, incomplete, runner=fake_run, windows=False)


CACHE_INPUT_DIRS = (
    "tools/local-data",
    "tools/game-data",
    "crates/nav-bake/src",
    "crates/client-data/src",
    "crates/api-read/src",
    "crates/nav-planner/src",
    "crates/rs2vm/src",
)
CACHE_INPUT_FILES = (
    "crates/nav-bake/Cargo.toml",
    "crates/api/Cargo.toml",
    "crates/api-read/Cargo.toml",
    "crates/nav-planner/Cargo.toml",
    "crates/rs2vm/Cargo.toml",
    "Cargo.lock",
)


def make_cache_repo(root):
    """Create every cache-key input inside a fake repo root."""
    for relative in CACHE_INPUT_DIRS:
        directory = root / relative
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "input.txt").write_text(f"content of {relative}")
    for relative in CACHE_INPUT_FILES:
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"[package]\nname = {relative}")


def make_cache_environment(root):
    """274+289 engine and content roots plus a target dir inside the repo."""
    environment = {"CARGO_TARGET_DIR": str(root / "cargo-target")}
    for revision in build.REVISIONS:
        engine = root / f"engine-{revision}"
        content = root / f"content-{revision}"
        engine.mkdir(parents=True)
        content.mkdir(parents=True)
        (engine / "marker.txt").write_text(f"engine {revision}")
        (content / "marker.txt").write_text(f"content {revision}")
        environment[f"GAME_DATA_{revision}_ENGINE"] = str(engine)
        environment[f"GAME_DATA_{revision}_CONTENT"] = str(content)
    return environment


def make_generating_runner(commands):
    """A runner that produces the cache outputs the real stages would."""

    def fake_run(command, *, cwd, env):
        commands.append(command)
        root = Path(cwd)
        if command[0] == "bun" and "--stage" in command:
            stage = command[command.index("--stage") + 1]
            game_data = root / "crates/api/data/game-data"
            if stage == "1":
                for revision in build.REVISIONS:
                    directory = game_data / revision
                    directory.mkdir(parents=True, exist_ok=True)
                    (directory / "quests.json").write_text(
                        json.dumps({"revision": revision})
                    )
                    (game_data / f"{revision}.json").write_text(
                        json.dumps({"revision": revision})
                    )
                (game_data / "bank-catalog.json").write_text("{}")
                (game_data / "cook-catalog.json").write_text("{}")
                (game_data / "gather-catalog.json").write_text("{}")
        elif "--export-crossings" in command:
            output = Path(command[command.index("--out") + 1])
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text(json.dumps({"schema": 3, "crossings": []}))
        elif str(command[0]).endswith("nav-pack"):
            output = Path(command[command.index("--out") + 1])
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_bytes(b"pack")
            Path(command[command.index("--flags-out") + 1]).write_bytes(b"flags")

    return fake_run


def remove_generated_outputs(root):
    """Delete every generated output so a restore is observable."""
    game_data = root / "crates/api/data/game-data"
    if game_data.exists():
        shutil.rmtree(game_data)
    nav_root = root / "target/local-data/nav"
    if nav_root.exists():
        shutil.rmtree(nav_root)
    projection = root / "target/local-data/prereq-crossings-289.json"
    projection.unlink(missing_ok=True)


class CacheTests(unittest.TestCase):
    def test_miss_stores_then_hit_restores_without_invoking_runner(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            commands = []
            runner = make_generating_runner(commands)

            stored = io.StringIO()
            with contextlib.redirect_stdout(stored):
                build.build_local_data(
                    root, environment, runner=runner, cache_root=cache_root
                )
            self.assertTrue(commands)
            self.assertRegex(stored.getvalue(), r"local-data cache stored: [0-9a-f]{16}")
            key = cache.cache_key(root, environment, build.REVISIONS)
            entry = cache_root / key
            self.assertTrue(entry.is_dir())
            self.assertTrue((entry / "crates/api/data/game-data/274.json").is_file())
            self.assertTrue((entry / "target/local-data/nav/289/274bot.navpack").is_file())
            self.assertTrue(
                (entry / "target/local-data/prereq-crossings-289.json").is_file()
            )

            # Second run: identical inputs hit the cache and skip every stage.
            remove_generated_outputs(root)
            self.assertFalse((root / "crates/api/data/game-data/274.json").exists())
            hit_commands = []
            hit = io.StringIO()
            with contextlib.redirect_stdout(hit):
                build.build_local_data(
                    root,
                    environment,
                    runner=make_generating_runner(hit_commands),
                    cache_root=cache_root,
                )
            self.assertEqual(hit_commands, [])
            self.assertRegex(hit.getvalue(), r"local-data cache hit: [0-9a-f]{16}")
            self.assertIn(str(entry), hit.getvalue())
            self.assertTrue((root / "crates/api/data/game-data/274.json").is_file())
            self.assertTrue((root / "crates/api/data/game-data/289/quests.json").is_file())
            self.assertTrue(
                (root / "target/local-data/nav/274/274bot.navpack").is_file()
            )
            self.assertTrue(
                (root / "target/local-data/prereq-crossings-289.json").is_file()
            )

    def test_store_tolerates_concurrent_publication_of_same_key(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            commands = []
            runner = make_generating_runner(commands)
            # Build without the cache so the outputs exist but nothing is stored.
            build.build_local_data(root, environment, runner=runner)
            key = cache.cache_key(root, environment, build.REVISIONS)
            entries = cache.collect_outputs(root, build.REVISIONS)
            self.assertTrue(entries)
            # A second process that also missed publishes the same key first
            # as a valid entry; storing over it must not raise and must keep it.
            rival = cache_root / key
            rival.mkdir(parents=True)
            (rival / "rival.txt").write_text("published first")
            (rival / cache.MANIFEST_NAME).write_text(json.dumps({
                "schema": cache.CACHE_SCHEMA,
                "revisions": list(build.REVISIONS),
                "files": {
                    "rival.txt": hashlib.sha256(b"published first").hexdigest()
                },
            }))
            cache.store(root, cache_root, entries, key, build.REVISIONS)
            self.assertEqual((rival / "rival.txt").read_text(), "published first")
            self.assertFalse((rival / "crates/api/data/game-data/274.json").exists())
            self.assertEqual(
                [path.name for path in cache_root.iterdir() if path.name.startswith(".")],
                [],
            )

    def test_no_cache_flag_bypasses_cache_entirely(self):
        captured = {}

        def fake_build(repo_root, environment, **kwargs):
            captured.update(kwargs)

        original = build.build_local_data
        build.build_local_data = fake_build
        try:
            with mock.patch.dict(os.environ, {}, clear=True):
                build.main(["--no-cache"])
                self.assertIsNone(captured["cache_root"])
                captured.clear()
                build.main(["--cache-dir", "/tmp/explicit-cache"])
                self.assertEqual(captured["cache_root"], Path("/tmp/explicit-cache"))
                captured.clear()
                build.main([])
                self.assertEqual(
                    captured["cache_root"],
                    Path.home() / ".cache" / "274bot" / "local-data",
                )
        finally:
            build.build_local_data = original

    def test_bot_local_data_cache_off_bypasses_and_values_set_root(self):
        for bypass in ("0", "off", "false", "none", "OFF", "False"):
            self.assertIsNone(
                cache.cache_root({"BOT_LOCAL_DATA_CACHE": bypass}), bypass
            )
        self.assertEqual(
            cache.cache_root({"BOT_LOCAL_DATA_CACHE": "/tmp/custom-cache"}),
            Path("/tmp/custom-cache"),
        )
        self.assertEqual(
            cache.cache_root({"XDG_CACHE_HOME": "/xdg"}),
            Path("/xdg/274bot/local-data"),
        )
        self.assertEqual(
            cache.cache_root({}, cli_cache_dir="/explicit"),
            Path("/explicit"),
        )

    def test_cache_key_changes_with_any_input(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            base = cache.cache_key(root, environment, build.REVISIONS)
            self.assertEqual(base, cache.cache_key(root, environment, build.REVISIONS))

            (root / "tools/game-data/input.txt").write_text("changed generator")
            self.assertNotEqual(base, cache.cache_key(root, environment, build.REVISIONS))

            (root / "tools/game-data/input.txt").write_text("content of tools/game-data")
            self.assertEqual(base, cache.cache_key(root, environment, build.REVISIONS))

            (root / "engine-289/marker.txt").write_text("changed engine")
            self.assertNotEqual(base, cache.cache_key(root, environment, build.REVISIONS))

            (root / "engine-289/marker.txt").write_text("engine 289")
            environment["GAME_DATA_289_ENGINE"] = str(root / "engine-289-renamed")
            (root / "engine-289-renamed").mkdir()
            (root / "engine-289-renamed/marker.txt").write_text("engine 289")
            self.assertNotEqual(
                base, cache.cache_key(root, environment, build.REVISIONS)
            )

            (root / "engine-377").mkdir()
            (root / "content-377").mkdir()
            environment["GAME_DATA_377_ENGINE"] = str(root / "engine-377")
            environment["GAME_DATA_377_CONTENT"] = str(root / "content-377")
            self.assertNotEqual(
                base,
                cache.cache_key(root, environment, build.REVISIONS + ("377",)),
            )

    def test_restore_replaces_stale_outputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            commands = []
            runner = make_generating_runner(commands)
            with contextlib.redirect_stdout(io.StringIO()):
                build.build_local_data(
                    root, environment, runner=runner, cache_root=cache_root
                )
            key = cache.cache_key(root, environment, build.REVISIONS)
            entry = cache_root / key
            # Stale files belonging to restored revisions are replaced/pruned,
            # while unselected revisions (377/) and unrelated files under
            # target/local-data/ are preserved (matching a cache miss).
            stale = root / "crates/api/data/game-data/274.json"
            stale.write_text("stale")
            stale_selected = root / "crates/api/data/game-data/289/stale.json"
            stale_selected.write_text("stale 289")
            unselected_dir = root / "crates/api/data/game-data/377"
            unselected_dir.mkdir(parents=True)
            (unselected_dir / "quests.json").write_text("keep 377")
            unrelated = root / "target/local-data/other/keep.txt"
            unrelated.parent.mkdir(parents=True)
            unrelated.write_text("keep unrelated")
            entries = cache.entry_files(entry)
            self.assertTrue(cache.restore(root, entry, entries))
            self.assertEqual(json.loads(stale.read_text())["revision"], "274")
            self.assertTrue((root / "crates/api/data/game-data/289/quests.json").is_file())
            self.assertFalse(stale_selected.exists())
            self.assertTrue((unselected_dir / "quests.json").is_file())
            self.assertTrue(unrelated.is_file())

    def test_restore_copies_are_independent_of_cache_entry(self):
        # C1: restored files are fresh copies with their own inodes, so
        # writing to a restored file can never corrupt the cache entry.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            with contextlib.redirect_stdout(io.StringIO()):
                build.build_local_data(
                    root,
                    environment,
                    runner=make_generating_runner([]),
                    cache_root=cache_root,
                )
            entry = cache_root / cache.cache_key(root, environment, build.REVISIONS)
            manifest = json.loads((entry / "manifest.json").read_text())
            self.assertEqual(manifest["schema"], cache.CACHE_SCHEMA)
            self.assertEqual(manifest["revisions"], list(build.REVISIONS))
            relative = "crates/api/data/game-data/274.json"
            self.assertIn(relative, manifest["files"])
            remove_generated_outputs(root)
            entries = cache.entry_files(entry)
            self.assertNotIn("manifest.json", entries)
            self.assertTrue(cache.restore(root, entry, entries))
            restored = root / relative
            cached = entry / relative
            self.assertNotEqual(restored.stat().st_ino, cached.stat().st_ino)
            restored.write_text("corrupted by a later build step")
            self.assertEqual(json.loads(cached.read_text())["revision"], "274")

    def test_restore_refreshes_mtime_for_rerun_if_changed(self):
        # H1: the restored file gets a fresh current mtime, newer than an
        # older stored cache entry, so rerun-if-changed always sees a change.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            with contextlib.redirect_stdout(io.StringIO()):
                build.build_local_data(
                    root,
                    environment,
                    runner=make_generating_runner([]),
                    cache_root=cache_root,
                )
            entry = cache_root / cache.cache_key(root, environment, build.REVISIONS)
            relative = "crates/api/data/game-data/274.json"
            cached = entry / relative
            old = cached.stat().st_mtime - 10_000
            os.utime(cached, (old, old))
            remove_generated_outputs(root)
            entries = cache.entry_files(entry)
            self.assertTrue(cache.restore(root, entry, entries))
            self.assertGreater(
                (root / relative).stat().st_mtime, cached.stat().st_mtime
            )

    def test_cache_key_covers_git_state_and_ignored_engine_packs(self):
        # H3: staged changes, untracked file content, and the gitignored
        # engine pack directories all change the cache key.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            engine = root / "engine-git"
            engine.mkdir()
            environment["GAME_DATA_274_ENGINE"] = str(engine)

            def git(*args):
                subprocess.run(
                    [
                        "git",
                        "-c", "user.name=test",
                        "-c", "user.email=test@example.com",
                        *args,
                    ],
                    cwd=engine,
                    check=True,
                    capture_output=True,
                )

            (engine / ".gitignore").write_text("data/pack/\n")
            (engine / "tracked.txt").write_text("v1")
            pack = engine / "data/pack/client"
            pack.mkdir(parents=True)
            (pack / "map.dat").write_text("v1")
            git("init", "-q")
            git("add", "-A")
            git("commit", "-q", "-m", "base")
            base = cache.cache_key(root, environment, build.REVISIONS)
            self.assertEqual(
                base, cache.cache_key(root, environment, build.REVISIONS)
            )

            # Gitignored engine pack content (client and config) changes the key
            # even though git never reports the files.
            (pack / "map.dat").write_text("v2")
            changed = cache.cache_key(root, environment, build.REVISIONS)
            self.assertNotEqual(base, changed)
            base = changed
            config_pack = engine / "data/pack/config"
            config_pack.mkdir(parents=True)
            (config_pack / "loc.dat").write_text("c1")
            changed = cache.cache_key(root, environment, build.REVISIONS)
            self.assertNotEqual(base, changed)
            base = changed

            # A staged-but-uncommitted change is caught by git diff HEAD.
            (engine / "staged.txt").write_text("staged")
            git("add", "staged.txt")
            self.assertNotEqual(
                base, cache.cache_key(root, environment, build.REVISIONS)
            )

            # Untracked file content changes the key.
            (engine / "untracked.txt").write_text("a")
            changed = cache.cache_key(root, environment, build.REVISIONS)
            self.assertNotEqual(base, changed)
            (engine / "untracked.txt").write_text("b")
            self.assertNotEqual(
                changed, cache.cache_key(root, environment, build.REVISIONS)
            )

    def test_store_skips_leftovers_of_unselected_revisions(self):
        # M1: leftover 377 outputs are never stored into a 274+289 entry.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            with contextlib.redirect_stdout(io.StringIO()):
                build.build_local_data(
                    root,
                    environment,
                    runner=make_generating_runner([]),
                    cache_root=cache_root,
                )
            game_data = root / "crates/api/data/game-data"
            (game_data / "377.json").write_text(json.dumps({"revision": "377"}))
            leftover = game_data / "377"
            leftover.mkdir()
            (leftover / "quests.json").write_text(json.dumps({"revision": "377"}))
            entries = cache.collect_outputs(root, build.REVISIONS)
            self.assertNotIn("crates/api/data/game-data/377.json", entries)
            self.assertNotIn("crates/api/data/game-data/377/quests.json", entries)
            key = cache.cache_key(root, environment, build.REVISIONS)
            cache.store(root, cache_root, entries, key, build.REVISIONS)
            entry = cache_root / key
            self.assertFalse((entry / "crates/api/data/game-data/377.json").exists())
            self.assertFalse((entry / "crates/api/data/game-data/377").exists())
            self.assertTrue(
                (entry / "crates/api/data/game-data/274.json").is_file()
            )

    def test_damaged_entry_fails_restore_and_store_repairs_it(self):
        # M2: a corrupted cached file fails the whole restore, and the next
        # store cleanly replaces the damaged entry.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            with contextlib.redirect_stdout(io.StringIO()):
                build.build_local_data(
                    root,
                    environment,
                    runner=make_generating_runner([]),
                    cache_root=cache_root,
                )
            key = cache.cache_key(root, environment, build.REVISIONS)
            entry = cache_root / key
            relative = "crates/api/data/game-data/274.json"
            (entry / relative).write_text("corrupted")
            entries = cache.entry_files(entry)
            self.assertFalse(cache.restore(root, entry, entries))
            remove_generated_outputs(root)
            build.build_local_data(root, environment, runner=make_generating_runner([]))
            entries = cache.collect_outputs(root, build.REVISIONS)
            cache.store(root, cache_root, entries, key, build.REVISIONS)
            self.assertTrue((entry / "manifest.json").is_file())
            self.assertTrue(cache.restore(root, entry, cache.entry_files(entry)))
            self.assertEqual(
                json.loads((root / relative).read_text())["revision"], "274"
            )
            self.assertEqual(
                [path.name for path in cache_root.iterdir()], [key]
            )

    def test_legacy_schema_entry_never_restores_and_store_replaces_it(self):
        # Slice 3: an entry written under an older CACHE_SCHEMA (for example
        # the schema-1 cook/gather catalogs) must never be restored; the
        # next store replaces it and a fresh restore succeeds.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            cache_root = root / "cache"
            with contextlib.redirect_stdout(io.StringIO()):
                build.build_local_data(
                    root,
                    environment,
                    runner=make_generating_runner([]),
                    cache_root=cache_root,
                )
            key = cache.cache_key(root, environment, build.REVISIONS)
            entry = cache_root / key
            manifest_path = entry / "manifest.json"
            manifest = json.loads(manifest_path.read_text())
            manifest["schema"] = cache.CACHE_SCHEMA - 1
            manifest_path.write_text(json.dumps(manifest, sort_keys=True))
            entries = cache.entry_files(entry)
            remove_generated_outputs(root)
            self.assertFalse(cache.restore(root, entry, entries))
            self.assertFalse((root / "crates/api/data/game-data/274.json").exists())
            build.build_local_data(root, environment, runner=make_generating_runner([]))
            entries = cache.collect_outputs(root, build.REVISIONS)
            cache.store(root, cache_root, entries, key, build.REVISIONS)
            self.assertTrue(cache.restore(root, entry, cache.entry_files(entry)))
            self.assertEqual(
                json.loads((root / "crates/api/data/game-data/274.json").read_text())[
                    "revision"
                ],
                "274",
            )


class Revision377Tests(unittest.TestCase):
    def base_environment(self, root):
        environment = {}
        for revision in build.REVISIONS:
            environment[f"GAME_DATA_{revision}_ENGINE"] = str(root / f"engine-{revision}")
            environment[f"GAME_DATA_{revision}_CONTENT"] = str(root / f"content-{revision}")
        return environment

    def test_377_skipped_with_notice_when_obj_dat_missing(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            environment = self.base_environment(root)
            engine_377 = root / "engine-377"
            engine_377.mkdir()
            environment["GAME_DATA_377_ENGINE"] = str(engine_377)
            environment["GAME_DATA_377_CONTENT"] = str(root / "content-377")
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                revisions = build.selected_revisions(environment)
            self.assertEqual(revisions, build.REVISIONS)
            message = stderr.getvalue()
            self.assertIn("skipping revision 377", message)
            self.assertIn("data/pack/server/obj.dat", message)
            self.assertIn(str(engine_377), message)
            self.assertIn("BOT_REQUIRE_377=1", message)

    def test_bot_require_377_keeps_377_selected_when_obj_dat_missing(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            environment = self.base_environment(root)
            environment["GAME_DATA_377_ENGINE"] = str(root / "engine-377")
            environment["GAME_DATA_377_CONTENT"] = str(root / "content-377")
            environment["BOT_REQUIRE_377"] = "1"
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                revisions = build.selected_revisions(environment)
            self.assertEqual(revisions, build.REVISIONS + ("377",))
            self.assertEqual(stderr.getvalue(), "")

    def test_377_selected_when_obj_dat_present(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            environment = self.base_environment(root)
            obj_dat = root / "engine-377/data/pack/server/obj.dat"
            obj_dat.parent.mkdir(parents=True)
            obj_dat.write_bytes(b"obj")
            environment["GAME_DATA_377_ENGINE"] = str(root / "engine-377")
            environment["GAME_DATA_377_CONTENT"] = str(root / "content-377")
            self.assertEqual(
                build.selected_revisions(environment), build.REVISIONS + ("377",)
            )

    def test_only_one_377_variable_still_raises(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            environment = self.base_environment(root)
            environment["GAME_DATA_377_ENGINE"] = str(root / "engine-377")
            with self.assertRaisesRegex(ValueError, "GAME_DATA_377_ENGINE"):
                build.selected_revisions(environment)

    def test_skip_lets_274_289_build_continue(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            make_cache_repo(root)
            environment = make_cache_environment(root)
            engine_377 = root / "engine-377"
            engine_377.mkdir()
            environment["GAME_DATA_377_ENGINE"] = str(engine_377)
            environment["GAME_DATA_377_CONTENT"] = str(root / "content-377")
            commands = []
            runner = make_generating_runner(commands)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                build.build_local_data(root, environment, runner=runner)
            self.assertIn("skipping revision 377", stderr.getvalue())
            revisions_baked = [
                command[command.index("--revision") + 1]
                for command in commands
                if "--revision" in command and str(command[0]).endswith("nav-pack")
            ]
            self.assertEqual(revisions_baked, ["274", "289"])


if __name__ == "__main__":
    unittest.main()
