#!/usr/bin/env python3
"""Tests for `run_nightly.py`: the disk guard, the stable tree path, receipts,
the revision defaults, the cells file and the latency lane (settings, the
classifier, proxy-stats aggregation, the pass against a fake cell runner with
a real proxy subprocess, and the summary shape with the lane on and off).

The guard stops the Windows nightly from filling its disk: a Cargo target
folder over `NIGHTLY_TARGET_CAP_GB` is removed before the lanes and before
the build, and the night is UNAVAILABLE when the drive still has less free
space than `NIGHTLY_MIN_FREE_GB` after that. A target folder whose size
cannot be read in full counts as over the cap. Measurement and removal
share one walker that never goes into a symlink or a Windows junction, at
the top or nested. A link counts as 0 bytes and is removed as a link, and
nothing outside the target changes, not even a read-only file's mode. The
logon catch-up writes its UNAVAILABLE summary without running the guard.
The stable tree path
(`trees/<branch>`, a clean clone into the same path every night) stops Cargo
from adding a new set of artefacts for every new source path.

Run on Linux or Windows with the standard library only:

  python3 -B tools/nightly/test_run_nightly.py
"""
from __future__ import annotations

import errno
import contextlib
import json
import io
import hashlib
import gc
import os
import re
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import tarfile
import warnings
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from nightly_testutils import (
    accept_loop,
    assert_real_checkout_unchanged,
    echo_socket,
    enable_update_env,
    make_branch_repo as shared_make_branch_repo,
    record_real_checkout_state,
    throwaway_only_self_update,
)
# The tests judge the runner's defaults, not the calling host's service
# settings. A runner machine's environment (latency bands, a cells file,
# the 274 revision) changes run_nightly's import-time constants and
# would fail tests that assume the defaults - which is how malbec's
# self-check rejected good candidates when the installed checker still
# inherited the service environment. Drop NIGHTLY_* here, in this test
# process only, before importing the runner; keep the self-check guard.
for _key in [key for key in os.environ if key.startswith("NIGHTLY_")]:
    if _key != "NIGHTLY_SELF_CHECK_ACTIVE":
        del os.environ[_key]
os.environ.setdefault("NIGHTLY_ROOT", str(Path(tempfile.gettempdir()) / "run-nightly-test-root"))

import run_nightly as rn


_THROWAWAY_ROOT = Path(tempfile.gettempdir()).resolve()
_real_maybe_self_update = rn.maybe_self_update


def _throwaway_only_maybe_self_update(repo, *args, **kwargs):
    """The test-only self-update gate: only throwaway repos may be updated."""
    return throwaway_only_self_update(_real_maybe_self_update, repo, *args, **kwargs)


rn.maybe_self_update = _throwaway_only_maybe_self_update


def _record_real_checkout_state():
    """HEAD, branch and worktree state of the real checkout, if any."""
    return record_real_checkout_state(HERE.parent.parent)


_REAL_CHECKOUT_STATE = _record_real_checkout_state()


def tearDownModule():
    """No test may touch the real checkout this file runs from."""
    if _REAL_CHECKOUT_STATE is None:
        return
    assert_real_checkout_unchanged(_REAL_CHECKOUT_STATE, HERE.parent.parent)


def _fake_run_cell(calls):
    def run_cell(cell, *_args, **_kwargs):
        calls.append(cell)
        return rn.CellResult(
            cell=cell, result="PASS", branch="dev", commit="abcdef123",
            platform="macOS", wall_s=1.0,
        )
    return run_cell


def _fake_update_tree(entries, commit):
    def fake_update_tree(_branch, tree, _build_log):
        catalog = tree / rn.CATALOG_RS
        catalog.parent.mkdir(parents=True)
        catalog.write_text(
            "const REGISTRY: &[Entry] = &[\n"
            + "".join(f'    Entry::new("{name}"),\n' for name in entries)
            + "];\n", encoding="utf-8")
        return commit, commit[:9]
    return fake_update_tree


def make_target(root: Path, name: str, size: int) -> Path:
    target = root / name
    target.mkdir(parents=True)
    (target / "artefact").write_bytes(b"x" * size)
    return target


def mode_of(path: Path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


def make_symlink(link: Path, target: Path, *, directory: bool = False) -> None:
    try:
        os.symlink(target, link, target_is_directory=directory)
    except (OSError, NotImplementedError) as error:
        raise unittest.SkipTest(f"cannot create a symlink here: {error}")


def make_junction(link: Path, target: Path) -> None:
    result = subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(target)],
                            capture_output=True, text=True)
    if result.returncode != 0:
        raise unittest.SkipTest(f"mklink /J failed: {result.stdout} {result.stderr}")


def make_outside(root: Path) -> tuple[Path, Path]:
    """A directory outside the target under test, with one file in it."""
    outside = root / "outside"
    outside.mkdir()
    keep = outside / "keep.txt"
    keep.write_text("keep\n", encoding="utf-8")
    return outside, keep


class FakeDrive:
    """Free space that goes up by the size of every target removed since the start."""

    def __init__(self, targets: list[Path], base_free: int):
        self.targets = targets
        self.base_free = base_free
        self.initial = sum(rn.dir_size(target) for target in targets)

    def free(self, _path: Path) -> int:
        current = sum(rn.dir_size(target) for target in self.targets)
        return self.base_free + (self.initial - current)


class DirSizeTests(unittest.TestCase):
    def test_counts_nested_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.bin").write_bytes(b"x" * 100)
            (root / "sub").mkdir()
            (root / "sub" / "b.bin").write_bytes(b"y" * 250)
            self.assertEqual(rn.dir_size(root), 350)

    def test_missing_path_is_zero(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(rn.dir_size(Path(tmp) / "nope"), 0)

    @unittest.skipIf(os.name == "nt", "mode 000 does not stop a listing on Windows")
    @unittest.skipIf(getattr(os, "geteuid", lambda: 1)() == 0, "root can list a mode 000 folder")
    def test_an_unreadable_subfolder_raises_instead_of_a_partial_size(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "visible.bin").write_bytes(b"x" * 100)
            sub = root / "sub"
            sub.mkdir()
            (sub / "hidden.bin").write_bytes(b"y" * 5000)
            os.chmod(sub, 0)
            try:
                with self.assertRaises(OSError):
                    rn.dir_size(root)
            finally:
                os.chmod(sub, 0o700)

    def test_free_bytes_uses_existing_parent(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertGreater(rn.free_bytes(Path(tmp) / "nope" / "target"), 0)


class DiskGuardTests(unittest.TestCase):
    def guard(self, targets, cap, floor, base_free):
        drive = FakeDrive(targets, base_free)
        logs: list[str] = []
        with mock.patch.object(rn, "log", logs.append):
            reason = rn.disk_guard(targets, cap, floor, free_of=drive.free)
        return reason, logs

    def test_target_over_the_cap_is_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            primary = make_target(root, "dev-ci", 5000)
            other = make_target(root, "dev", 100)
            reason, logs = self.guard([primary, other], cap=1000, floor=1000, base_free=10**7)
            self.assertIsNone(reason)
            self.assertFalse(primary.exists())
            self.assertTrue(other.exists())
            self.assertEqual(len(logs), 1)
            self.assertIn("disk guard: removed", logs[0])
            self.assertIn("over the cap", logs[0])

    def test_floor_removes_the_primary_target_and_the_night_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            primary = make_target(root, "dev-ci", 5000)
            other = make_target(root, "dev", 4000)
            reason, logs = self.guard([primary, other], cap=10**9, floor=1000, base_free=100)
            self.assertIsNone(reason)
            self.assertFalse(primary.exists())
            # Removing the primary target freed enough space; the other stays.
            self.assertTrue(other.exists())
            self.assertEqual(len(logs), 1)
            self.assertIn("free space below the floor", logs[0])

    def test_floor_still_not_met_marks_the_night_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            primary = make_target(root, "dev-ci", 500)
            other = make_target(root, "dev", 500)
            reason, logs = self.guard([primary, other], cap=10**9, floor=100_000, base_free=100)
            self.assertIsNotNone(reason)
            self.assertIn("not enough free disk space", reason)
            self.assertIn("nothing was built", reason)
            self.assertFalse(primary.exists())
            self.assertFalse(other.exists())
            self.assertEqual(len(logs), 2)

    def test_under_the_cap_with_free_space_nothing_is_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            primary = make_target(Path(tmp), "dev-ci", 500)
            reason, logs = self.guard([primary], cap=1000, floor=1000, base_free=10**7)
            self.assertIsNone(reason)
            self.assertTrue(primary.exists())
            self.assertEqual(logs, [])

    def test_zero_cap_and_floor_turn_the_guard_off(self):
        with tempfile.TemporaryDirectory() as tmp:
            primary = make_target(Path(tmp), "dev-ci", 5000)
            logs: list[str] = []
            with mock.patch.object(rn, "log", logs.append):
                reason = rn.disk_guard([primary], 0, 0, free_of=lambda _path: 0)
            self.assertIsNone(reason)
            self.assertTrue(primary.exists())
            self.assertEqual(logs, [])

    def test_guard_disk_failure_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with mock.patch.object(rn, "ROOT", root), \
                    mock.patch.object(rn, "disk_guard", side_effect=OSError("folder is locked")):
                reason = rn.guard_disk("dev", root / "target" / "dev-ci")
            self.assertIsNotNone(reason)
            self.assertIn("disk guard failed", reason)
            self.assertIn("folder is locked", reason)
            self.assertIn("nothing was built", reason)

    def test_cap_without_a_floor_never_marks_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            primary = make_target(Path(tmp), "dev-ci", 5000)
            with mock.patch.object(rn, "log", lambda _message: None):
                reason = rn.disk_guard([primary], 1000, 0, free_of=lambda _path: 0)
            self.assertIsNone(reason)
            self.assertFalse(primary.exists())

    def test_missing_target_below_the_floor_is_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "dev-ci"
            reason = rn.disk_guard([missing], 1000, 1000, free_of=lambda _path: 0)
            self.assertIsNotNone(reason)
            self.assertIn("not enough free disk space", reason)

    def test_a_target_whose_size_cannot_be_read_is_removed_as_over_the_cap(self):
        with tempfile.TemporaryDirectory() as tmp:
            primary = make_target(Path(tmp), "dev-ci", 5000)

            def bad_size(_path):
                raise OSError("cannot list a subfolder")

            logs: list[str] = []
            with mock.patch.object(rn, "log", logs.append):
                reason = rn.disk_guard([primary], 1000, 1000, size_of=bad_size,
                                       free_of=lambda _path: 10**7)
            self.assertIsNone(reason)
            self.assertFalse(os.path.lexists(primary))
            self.assertEqual(len(logs), 1)
            self.assertIn("disk guard: removed", logs[0])
            self.assertIn("size could not be read", logs[0])

    @unittest.skipIf(os.name == "nt", "mode 000 does not stop a listing on Windows")
    @unittest.skipIf(getattr(os, "geteuid", lambda: 1)() == 0, "root can list a mode 000 folder")
    def test_an_unreadable_subfolder_inside_an_over_cap_target_is_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "dev-ci"
            target.mkdir()
            (target / "visible.bin").write_bytes(b"x" * 100)
            sub = target / "sub"
            sub.mkdir()
            (sub / "hidden.bin").write_bytes(b"y" * 5000)
            os.chmod(sub, 0)
            logs: list[str] = []
            try:
                with mock.patch.object(rn, "log", logs.append):
                    reason = rn.disk_guard([target], 1000, 1000, free_of=lambda _path: 10**7)
                self.assertIsNone(reason)
                self.assertFalse(os.path.lexists(target))
                self.assertEqual(len(logs), 1)
                self.assertIn("size could not be read", logs[0])
            finally:
                if sub.exists():
                    os.chmod(sub, 0o700)

    def test_a_removal_that_leaves_the_target_in_place_is_a_guard_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            primary = make_target(Path(tmp), "dev-ci", 5000)
            logs: list[str] = []
            with mock.patch.object(rn, "log", logs.append):
                with self.assertRaises(OSError):
                    rn.disk_guard([primary], 1000, 1000, free_of=lambda _path: 10**7,
                                  remove=lambda _path: None)
            self.assertTrue(os.path.lexists(primary))
            self.assertEqual(logs, [])

    def test_a_removal_that_fails_twice_marks_the_night_unavailable(self):
        # The real removal code, with every unlink locked. The first try
        # and the retry after the permission fix both fail.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            primary = make_target(root / "target", "dev-ci", 5000)
            before = mode_of(primary)
            logs: list[str] = []
            try:
                with mock.patch.object(rn, "ROOT", root), \
                        mock.patch.object(rn, "GB", 1), \
                        mock.patch.object(rn, "TARGET_CAP_GB", 1000), \
                        mock.patch.object(rn, "MIN_FREE_GB", 0), \
                        mock.patch.object(rn, "log", logs.append), \
                        mock.patch("os.unlink", side_effect=OSError("folder is locked")) as unlink:
                    reason = rn.guard_disk("dev", primary)
                self.assertIsNotNone(reason)
                self.assertIn("disk guard failed", reason)
                self.assertIn("folder is locked", reason)
                self.assertIn("nothing was built", reason)
                self.assertGreaterEqual(unlink.call_count, 2)
                self.assertTrue(os.path.lexists(primary))
                self.assertEqual(logs, [])
                # A permission fix adds permissions. It never strips them.
                self.assertEqual(mode_of(primary), before)
            finally:
                if primary.exists():
                    os.chmod(primary, 0o755)

    def test_a_top_level_symlink_target_is_unlinked_and_the_outside_folder_is_untouched(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            outside, keep = make_outside(root)
            before = mode_of(outside)
            link = root / "dev-ci"
            make_symlink(link, outside, directory=True)
            logs: list[str] = []
            try:
                with mock.patch.object(rn, "log", logs.append):
                    reason = rn.disk_guard(
                        [link], 10**9, 1000,
                        free_of=lambda _path: 0 if os.path.lexists(link) else 10**7)
                self.assertIsNone(reason)
                self.assertFalse(os.path.lexists(link))
                self.assertEqual(keep.read_text(encoding="utf-8"), "keep\n")
                self.assertEqual(mode_of(outside), before)
                self.assertEqual(len(logs), 1)
                self.assertIn("disk guard: removed", logs[0])
            finally:
                if outside.exists():
                    os.chmod(outside, 0o755)


def git(*args: str, cwd: Path) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class StableTreeTests(unittest.TestCase):
    def make_source(self, root: Path) -> Path:
        src = root / "src"
        src.mkdir()
        git("init", "-q", cwd=src)
        git("symbolic-ref", "HEAD", "refs/heads/main", cwd=src)
        (src / "f.txt").write_text("v1\n", encoding="utf-8")
        git("add", ".", cwd=src)
        git("-c", "user.name=test", "-c", "user.email=test@example.invalid", "commit", "-qm", "v1", cwd=src)
        return src

    def commit_v2(self, src: Path) -> None:
        (src / "f.txt").write_text("v2\n", encoding="utf-8")
        git("add", ".", cwd=src)
        git("-c", "user.name=test", "-c", "user.email=test@example.invalid", "commit", "-qm", "v2", cwd=src)

    def test_fresh_tree_clones_into_the_same_stable_path_every_night(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "nightly"
            root.mkdir()
            src = self.make_source(Path(tmp))
            build_log = root / "build.log"
            with mock.patch.object(rn, "ROOT", root), mock.patch.object(rn, "REPO_URL", str(src)):
                tree, full, _short = rn.fresh_tree("main", build_log)
                self.assertEqual(tree, root / "trees" / "main")
                self.assertEqual(tree, rn.tree_path("main"))
                self.assertEqual((tree / "f.txt").read_text(encoding="utf-8"), "v1\n")
                self.assertEqual(full, git("rev-parse", "HEAD", cwd=src))

                # A stale file from tonight must not survive into tomorrow.
                (tree / "stale.txt").write_text("stale\n", encoding="utf-8")
                self.commit_v2(src)
                tree2, full2, _short2 = rn.fresh_tree("main", build_log)
                self.assertEqual(tree2, tree)
                self.assertFalse((tree2 / "stale.txt").exists())
                self.assertEqual((tree2 / "f.txt").read_text(encoding="utf-8"), "v2\n")
                self.assertEqual(full2, git("rev-parse", "HEAD", cwd=src))
                self.assertEqual([entry.name for entry in (root / "trees").iterdir()], ["main"])

    def test_existing_tree_fetches_from_the_selected_pinned_repository(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "upstream"
            source.mkdir()
            git("init", "-q", cwd=source)
            git("symbolic-ref", "HEAD", "refs/heads/dev", cwd=source)
            (source / "source.txt").write_text("pinned\n", encoding="utf-8")
            git("add", ".", cwd=source)
            git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "pinned", cwd=source)
            pinned = git("rev-parse", "HEAD", cwd=source)
            pin_repo = root / "dev-pin.git"
            subprocess.run(["git", "clone", "-q", "--bare", str(source), str(pin_repo)], check=True)

            (source / "source.txt").write_text("new upstream\n", encoding="utf-8")
            git("add", ".", cwd=source)
            git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "new upstream", cwd=source)
            tree = root / "tree"
            subprocess.run(["git", "clone", "-q", "--no-checkout", str(source), str(tree)], check=True)
            build_log = root / "build.log"

            with mock.patch.object(rn, "REPO_URL", str(pin_repo)):
                full, short = rn.update_tree("dev", tree, build_log)

            self.assertEqual(full, pinned)
            self.assertEqual(short, pinned[:9])
            self.assertEqual((tree / "source.txt").read_text(encoding="utf-8"), "pinned\n")
            self.assertEqual(git("remote", "get-url", "origin", cwd=tree), str(pin_repo))


    def test_prune_trees_keeps_only_stable_branch_trees(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            trees = root / "trees"
            for name in ("dev", "dev-abc123def-20261017T230000", "old-branch"):
                (trees / name).mkdir(parents=True)
            with mock.patch.object(rn, "ROOT", root), mock.patch.object(rn, "log", lambda _m: None):
                rn.prune_trees(["dev"])
            self.assertEqual([entry.name for entry in trees.iterdir()], ["dev"])

    def test_prune_trees_without_a_trees_folder_is_a_no_op(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "dev").mkdir()
            (root / "dev" / "keep.txt").write_text("kept\n", encoding="utf-8")
            (root / "old-branch").mkdir()
            (root / "runs.json").write_text("{}\n", encoding="utf-8")

            def snapshot():
                return sorted(
                    (str(path.relative_to(root)), path.read_bytes() if path.is_file() else None)
                    for path in root.rglob("*"))

            before = snapshot()
            logged = []
            with mock.patch.object(rn, "ROOT", root), mock.patch.object(rn, "log", logged.append):
                rn.prune_trees(["dev"])
            self.assertEqual(snapshot(), before)
            self.assertEqual(logged, [])


class GuardDefaultsTests(unittest.TestCase):
    def import_constants(self, extra_env: dict) -> list[str]:
        env = {key: value for key, value in os.environ.items() if not key.startswith("NIGHTLY_")}
        env.update(extra_env)
        out = subprocess.run(
            [sys.executable, "-c",
             "import run_nightly as r; print(r.TARGET_CAP_GB, r.MIN_FREE_GB, r.FRESH_TREES)"],
            cwd=HERE, env=env, check=True, capture_output=True, text=True).stdout.split()
        return out

    @unittest.skipIf(os.name == "nt", "the Linux defaults do not apply on Windows")
    def test_linux_defaults_leave_the_guard_off(self):
        # The Linux VM's disk is 100 GB in total; the 100 GB floor must not
        # apply there, and malbec's behaviour stays as it was.
        self.assertEqual(self.import_constants({}), ["0", "0", "False"])

    def test_the_variables_turn_the_guard_on(self):
        out = self.import_constants({"NIGHTLY_TARGET_CAP_GB": "7", "NIGHTLY_MIN_FREE_GB": "9"})
        self.assertEqual(out[:2], ["7", "9"])


class RunBranchDiskGuardTests(unittest.TestCase):
    def test_a_full_disk_writes_a_complete_unavailable_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ci = make_target(root / "target", "dev-ci", 500)
            build_target = make_target(root / "target", "dev", 500)

            fake_update_tree = _fake_update_tree(["walk"], "b" * 40)

            patches = [
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "STEPS", ["lanes", "tui"]),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                mock.patch.object(rn, "ENGINE_MODE", "remote"),
                mock.patch.object(rn, "TARGET_CAP_GB", 40),
                mock.patch.object(rn, "MIN_FREE_GB", 100),
                mock.patch.object(rn, "free_bytes", lambda _path: 0),
                mock.patch.object(rn, "update_tree", fake_update_tree),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                run_dir = rn.run_branch("dev", 1, None, None)
            finally:
                for patch in patches:
                    patch.stop()

            summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertIn("not enough free disk space", summary["unavailable"])
            self.assertTrue(summary["lanes"])
            self.assertEqual({row["result"] for row in summary["lanes"]}, {"UNAVAILABLE"})
            self.assertEqual({row["result"] for row in summary["cells"]}, {"UNAVAILABLE"})
            self.assertFalse(summary["build"]["ran"])
            self.assertTrue((run_dir / "DONE").is_file())
            self.assertFalse(ci.exists())
            self.assertFalse(build_target.exists())


class RunBranchLocalDataTests(unittest.TestCase):
    def test_post_adr_data_is_prepared_before_test_lanes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            events = []
            local_inputs = {}
            for revision in ("274", "289"):
                for kind in ("ENGINE", "CONTENT"):
                    path = root / f"{revision}-{kind.lower()}"
                    path.mkdir()
                    local_inputs[f"NIGHTLY_GAME_DATA_{revision}_{kind}"] = str(path)
            bun = root / "bun"
            bun.write_text("#!/bin/sh\n", encoding="utf-8")

            def fake_update_tree(_branch, tree, _build_log):
                generator = tree / "tools" / "local-data" / "build.py"
                generator.parent.mkdir(parents=True)
                generator.write_text("# generator\n", encoding="utf-8")
                return "a" * 40, "a" * 9

            def fake_prepare(tree, _target, _build_log, timeout):
                self.assertGreater(timeout, 0)
                events.append("prepare")
                pack = tree / "target" / "local-data" / "nav" / "289" / "274bot.navpack"
                pack.parent.mkdir(parents=True)
                pack.write_bytes(b"pack")
                pack.with_suffix(".navflags").write_bytes(b"flags")

            def fake_lanes(tree, *_args):
                self.assertEqual(events, ["prepare"])
                self.assertEqual(
                    rn.lane_asset_env(tree)["NAV_PACK"],
                    str(tree / "target" / "local-data" / "nav" / "289" / "274bot.navpack"))
                events.append("lanes")
                return []

            patches = [
                mock.patch.dict(os.environ, {**local_inputs, "BUN_EXECUTABLE": str(bun)}),
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "STEPS", ["lanes"]),
                mock.patch.object(rn, "REVISION", "289"),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                mock.patch.object(rn, "ENGINE_MODE", "remote"),
                mock.patch.object(rn, "guard_disk", return_value=None),
                mock.patch.object(rn, "update_tree", side_effect=fake_update_tree),
                mock.patch.object(rn, "catalog_cells", return_value=[]),
                mock.patch.object(rn, "prepare_nightly_data", side_effect=fake_prepare),
                mock.patch.object(rn, "run_lanes", side_effect=fake_lanes),
                mock.patch.object(rn, "copy_engine"),
                mock.patch.object(rn, "console_session", return_value=(True, "ok", {})),
                mock.patch.object(rn, "note_quiet_lock", return_value=False),
                mock.patch.object(rn, "read_skips", return_value={}),
                mock.patch.object(rn, "snapshot_ready", return_value=False),
                mock.patch.object(rn, "check_rs2b0t_api_drift",
                                  return_value={"status": "unavailable", "reason": "test"}),
                mock.patch.object(rn, "git_head", return_value="a" * 40),
                mock.patch.object(rn, "log"),
            ]
            for patch in patches:
                patch.start()
            try:
                run_dir = rn.run_branch("dev", 1, None, ["test-workspace"])
            finally:
                for patch in reversed(patches):
                    patch.stop()

            self.assertEqual(events, ["prepare", "lanes"])
            summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertTrue(summary["steps"]["lanes"]["status"].startswith("ran:"))


class RmtreeTests(unittest.TestCase):
    def test_a_top_level_symlink_to_an_outside_folder_is_unlinked_not_followed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            outside, keep = make_outside(root)
            before = mode_of(outside)
            link = root / "dev-ci"
            make_symlink(link, outside, directory=True)
            try:
                rn.rmtree(link)
                self.assertFalse(os.path.lexists(link))
                self.assertEqual(keep.read_text(encoding="utf-8"), "keep\n")
                self.assertEqual(mode_of(outside), before)
            finally:
                if outside.exists():
                    os.chmod(outside, 0o755)

    def test_read_only_files_and_folders_inside_the_target_are_removed(self):
        # git's object files are read-only, and Windows refuses to unlink a
        # read-only file. A folder without owner write blocks the removal of
        # its entries on Linux.
        with tempfile.TemporaryDirectory() as tmp:
            target = make_target(Path(tmp), "dev-ci", 500)
            sub = target / "objects"
            sub.mkdir()
            readonly = sub / "pack.idx"
            readonly.write_bytes(b"p" * 300)
            os.chmod(readonly, 0o444)
            os.chmod(sub, 0o555)
            try:
                self.assertEqual(rn.dir_size(target), 800)
                rn.rmtree(target)
                self.assertFalse(os.path.lexists(target))
            finally:
                if sub.exists():
                    os.chmod(sub, 0o755)

    def test_a_removal_that_fails_twice_raises(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = make_target(Path(tmp), "dev-ci", 500)
            before = mode_of(target)
            try:
                with mock.patch("os.unlink", side_effect=OSError("folder is locked")) as unlink:
                    with self.assertRaises(OSError):
                        rn.rmtree(target)
                # The first try and the retry after the permission fix both ran.
                self.assertGreaterEqual(unlink.call_count, 2)
                self.assertTrue(os.path.lexists(target))
                # A permission fix adds permissions. It never strips them.
                self.assertEqual(mode_of(target), before)
            finally:
                if target.exists():
                    os.chmod(target, 0o755)

    @unittest.skipUnless(os.name == "nt", "junctions exist only on Windows")
    def test_a_top_level_junction_to_an_outside_folder_is_unlinked_not_followed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            outside, keep = make_outside(root)
            before = mode_of(outside)
            link = root / "dev-ci"
            make_junction(link, outside)
            self.assertTrue(os.path.isjunction(link))
            rn.rmtree(link)
            self.assertFalse(os.path.lexists(link))
            self.assertEqual(keep.read_text(encoding="utf-8"), "keep\n")
            self.assertEqual(mode_of(outside), before)


def make_readonly_outside(root: Path) -> tuple[Path, Path]:
    """A folder outside the target under test, with one read-only 8000-byte file in it."""
    outside = root / "outside"
    outside.mkdir()
    readonly = outside / "readonly.bin"
    readonly.write_bytes(b"r" * 8000)
    os.chmod(readonly, 0o444)
    return outside, readonly


def outside_state(outside: Path) -> tuple:
    """The folder's mode and, for each entry in it, its name, mode and bytes."""
    return (mode_of(outside),
            sorted((entry.name, mode_of(entry), entry.read_bytes()) for entry in outside.iterdir()))


class NestedLinkCases:
    """A link inside a target folder, to a folder outside it that holds a read-only file.

    The link is one level down (`dev-ci/sub/link`). Removal and measurement
    must not go through it: the outside folder, its file, the file's bytes
    and both modes stay the same, and the outside bytes are not counted.
    Each subclass makes one kind of link.
    """

    def make_dir_link(self, link: Path, target: Path) -> None:
        raise NotImplementedError

    def make_case(self, root: Path, size: int) -> tuple[Path, Path, Path]:
        outside, readonly = make_readonly_outside(root)
        self.assertEqual(mode_of(readonly), 0o444)
        target = make_target(root, "dev-ci", size)
        (target / "sub").mkdir()
        self.make_dir_link(target / "sub" / "link", outside)
        # The link works: the outside file is visible through it.
        self.assertEqual((target / "sub" / "link" / "readonly.bin").read_bytes(), b"r" * 8000)
        return outside, readonly, target

    def test_rmtree_removes_the_link_and_leaves_the_outside_folder_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp:
            outside, readonly, target = self.make_case(Path(tmp), 500)
            before = outside_state(outside)
            rn.rmtree(target)
            self.assertFalse(os.path.lexists(target))
            self.assertEqual(outside_state(outside), before)
            self.assertEqual(mode_of(readonly), 0o444)
            self.assertEqual(readonly.read_bytes(), b"r" * 8000)

    def test_dir_size_does_not_count_the_outside_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            outside, _readonly, target = self.make_case(Path(tmp), 10)
            before = outside_state(outside)
            self.assertEqual(rn.dir_size(target), 10)
            self.assertEqual(outside_state(outside), before)

    def test_the_guard_removes_the_target_and_leaves_the_outside_folder_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp:
            outside, readonly, target = self.make_case(Path(tmp), 5000)
            before = outside_state(outside)
            logs: list[str] = []
            with mock.patch.object(rn, "log", logs.append):
                reason = rn.disk_guard([target], 1000, 1000, free_of=lambda _path: 10**7)
            self.assertIsNone(reason)
            self.assertFalse(os.path.lexists(target))
            self.assertEqual(len(logs), 1)
            self.assertIn("disk guard: removed", logs[0])
            # The size was read. The log does not use the size-unknown path.
            self.assertIn("(over the cap: size", logs[0])
            self.assertNotIn("size could not be read", logs[0])
            self.assertEqual(outside_state(outside), before)
            self.assertEqual(mode_of(readonly), 0o444)

    def test_the_guard_logs_no_removal_when_the_target_stays(self):
        with tempfile.TemporaryDirectory() as tmp:
            outside, readonly, target = self.make_case(Path(tmp), 5000)
            before = outside_state(outside)
            logs: list[str] = []
            with mock.patch.object(rn, "log", logs.append), \
                    mock.patch("os.rmdir", side_effect=OSError("folder is locked")):
                with self.assertRaises(OSError):
                    rn.disk_guard([target], 1000, 1000, free_of=lambda _path: 10**7)
            self.assertTrue(os.path.lexists(target))
            self.assertEqual(logs, [])
            self.assertEqual(outside_state(outside), before)
            self.assertEqual(mode_of(readonly), 0o444)


class NestedSymlinkTests(NestedLinkCases, unittest.TestCase):
    def make_dir_link(self, link: Path, target: Path) -> None:
        make_symlink(link, target, directory=True)

    def test_a_nested_symlink_to_an_outside_file_is_not_followed_or_counted(self):
        with tempfile.TemporaryDirectory() as tmp:
            outside, readonly, target = self.make_case(Path(tmp), 10)
            make_symlink(target / "sub" / "filelink", readonly)
            before = outside_state(outside)
            self.assertEqual(rn.dir_size(target), 10)
            rn.rmtree(target)
            self.assertFalse(os.path.lexists(target))
            self.assertEqual(outside_state(outside), before)


@unittest.skipUnless(os.name == "nt", "junctions exist only on Windows")
class NestedJunctionTests(NestedLinkCases, unittest.TestCase):
    def make_dir_link(self, link: Path, target: Path) -> None:
        make_junction(link, target)
        self.assertTrue(os.path.isjunction(link))
        self.assertFalse(os.path.islink(link))


class CatchUpTests(unittest.TestCase):
    def test_catch_up_writes_the_summary_without_running_the_disk_guard(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            over_cap = make_target(root / "target", "dev-ci", 5000)

            fake_update_tree = _fake_update_tree(["walk"], "b" * 40)

            guard = mock.Mock(side_effect=AssertionError("the disk guard ran during catch-up"))
            patches = [
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "STEPS", ["lanes", "tui"]),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                mock.patch.object(rn, "ENGINE_MODE", "remote"),
                mock.patch.object(rn, "TARGET_CAP_GB", 40),
                mock.patch.object(rn, "MIN_FREE_GB", 100),
                mock.patch.object(rn, "free_bytes", lambda _path: 0),
                mock.patch.object(rn, "update_tree", fake_update_tree),
                mock.patch.object(rn, "guard_disk", guard),
                mock.patch.object(rn, "log", lambda _message: None),
                # main() self-updates the runner checkout before anything else.
                # The catch-up path under test never reaches the network: run
                # the test with the update disabled, whatever the ambient
                # environment opts into, so the real checkout is untouched.
                mock.patch.object(rn, "maybe_self_update",
                                  lambda *args, **kwargs: {"status": "disabled", "from": "test",
                                                           "to": "test",
                                                           "detail": "self-update disabled in tests"}),
                mock.patch.object(sys, "argv", ["run_nightly.py", "--catch-up", "--branch", "dev"]),
            ]
            for patch in patches:
                patch.start()
            try:
                # main() holds the lock file open for the life of the
                # process. In this test process that only warns at return.
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", ResourceWarning)
                    result = rn.main()
                    gc.collect()
            finally:
                for patch in patches:
                    patch.stop()

            self.assertEqual(result, 0)
            guard.assert_not_called()
            summaries = sorted((root / "runs").glob("*/summary.json"))
            self.assertEqual(len(summaries), 1)
            run_dir = summaries[0].parent
            summary = json.loads(summaries[0].read_text(encoding="utf-8"))
            self.assertIn("console session not active", summary["unavailable"])
            self.assertTrue(summary["lanes"])
            self.assertEqual({row["result"] for row in summary["lanes"]}, {"UNAVAILABLE"})
            self.assertEqual({row["result"] for row in summary["cells"]}, {"UNAVAILABLE"})
            self.assertFalse(summary["build"]["ran"])
            self.assertTrue((run_dir / "DONE").is_file())
            # The guard did not run, so nothing was removed either. The next
            # scheduled night removes the over-cap target.
            self.assertTrue(os.path.lexists(over_cap))


class LaneEnvironmentTests(unittest.TestCase):
    def asset_env(self, root: Path, *, snapshot: bool, baseline: bool) -> dict:
        nav_snapshot = root / "nav-snapshot"
        if snapshot:
            snap_dir = nav_snapshot / "0123456789abcdef"
            snap_dir.mkdir(parents=True)
            (snap_dir / "versionlist").write_bytes(b"v")
        baseline_path = root / "inspect.fb"
        if baseline:
            baseline_path.write_bytes(b"capture")
        with mock.patch.object(rn, "NAV_SNAPSHOT", nav_snapshot), \
                mock.patch.object(rn, "INSPECT_BASELINE", baseline_path):
            return rn.lane_asset_env()

    def test_every_test_lane_receives_the_asset_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            expected = self.asset_env(Path(tmp), snapshot=True, baseline=True)
        pack = str(rn.NAV_FIXTURE)
        self.assertEqual(expected["NAV_PACK"], pack)
        self.assertEqual(expected["WORLD_NAV_PACK"], pack)
        self.assertEqual(expected["NAV_ARRIVAL_PACK"], pack)
        self.assertEqual(expected["ENGINE_DIR"], str(rn.ENGINE_PRISTINE / "engine"))
        self.assertEqual(expected["WORLD_ENGINE_DIR"], str(rn.ENGINE_PRISTINE / "engine"))
        self.assertIn("BOT_NAV_SNAPSHOT_ROOT", expected)
        self.assertIn("T5W_INSPECT_CAPTURE_BASELINE", expected)
        with mock.patch.object(rn, "lane_asset_env", return_value=dict(expected)):
            lanes = {name: extra for name, _args, extra in rn.lane_list(None)}
        for name, extra in lanes.items():
            with self.subTest(lane=name):
                if name.startswith("test-"):
                    self.assertEqual(extra, expected)
                else:
                    self.assertEqual(extra, {})

    def test_the_script_load_lane_follows_the_tree_layout(self):
        def lane_args(tree):
            return {name: args for name, args, _extra in rn.lane_list(tree)}["test-script-load"]

        post_s1 = ["test", "--locked", "-p", "script-js", "--tests", "--no-fail-fast"]
        pre_s1 = ["test", "--locked", "-p", "script", "--features", "load", "--tests",
                  "--no-fail-fast"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, crate in (("post", "script-js"), ("pre", "script")):
                manifest = root / name / "crates" / crate / "Cargo.toml"
                manifest.parent.mkdir(parents=True)
                manifest.write_text("[package]\nname = \"x\"\n", encoding="utf-8")
            self.assertEqual(lane_args(root / "post"), post_s1)
            self.assertEqual(lane_args(root / "pre"), pre_s1)
        self.assertEqual(lane_args(None), post_s1)

    def test_missing_snapshot_and_baseline_stay_unset(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self.asset_env(Path(tmp), snapshot=False, baseline=False)
        self.assertNotIn("BOT_NAV_SNAPSHOT_ROOT", env)
        self.assertNotIn("T5W_INSPECT_CAPTURE_BASELINE", env)
        self.assertEqual(env["NAV_PACK"], str(rn.NAV_FIXTURE))

    def test_test_lanes_receive_staged_catalog_and_multiway_inputs(self):
        configured = {
            "NIGHTLY_FROZEN_CATALOG": "/guest/input/frozen-catalog",
            "NIGHTLY_CATALOGS_ROOT": "/guest/input/catalogs",
            "NIGHTLY_MULTIWAY_CSV": "/guest/input/multiway.csv",
            "RS2B0T": "/host/catalog-must-not-win",
        }
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, configured):
            env = self.asset_env(Path(tmp), snapshot=False, baseline=False)
        self.assertEqual(env["RS2B0T"], configured["NIGHTLY_FROZEN_CATALOG"])
        self.assertEqual(env["RS2B0T_CATALOGS_ROOT"], configured["NIGHTLY_CATALOGS_ROOT"])
        self.assertEqual(env["BOT_NAV_CONTENT_DIR_MULTIWAY_CSV"], configured["NIGHTLY_MULTIWAY_CSV"])


    def test_post_adr_test_lanes_use_the_tree_pack_for_each_revision(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree = root / "post-adr"
            generator = tree / "tools" / "local-data" / "build.py"
            generator.parent.mkdir(parents=True)
            generator.write_text("# generator\n", encoding="utf-8")
            roots = {}
            local_inputs = {}
            for revision in ("274", "289"):
                for kind in ("engine", "content"):
                    path = root / f"{kind}-{revision}"
                    path.mkdir()
                    roots[(revision, kind.upper())] = path.resolve()
                    local_inputs[f"NIGHTLY_GAME_DATA_{revision}_{kind.upper()}"] = str(path)
            bun = root / "bun"
            bun.write_text("#!/bin/sh\n", encoding="utf-8")
            with mock.patch.dict(os.environ, {**local_inputs, "BUN_EXECUTABLE": str(bun)}):
                for revision in ("289", "274"):
                    pack = tree / "target" / "local-data" / "nav" / revision / "274bot.navpack"
                    pack.parent.mkdir(parents=True)
                    pack.write_bytes(b"pack")
                    pack.with_suffix(".navflags").write_bytes(b"flags")
                    with mock.patch.object(rn, "REVISION", revision):
                        lanes = rn.lane_list(tree)
                    for name, _args, extra in lanes:
                        if name.startswith("test-"):
                            with self.subTest(revision=revision, lane=name):
                                for key in ("NAV_PACK", "WORLD_NAV_PACK", "NAV_ARRIVAL_PACK"):
                                    self.assertEqual(extra[key], str(pack))
                                self.assertEqual(
                                    extra["ISOLATED_289_ENGINE_DIR"], str(roots[("289", "ENGINE")]))
                                self.assertEqual(
                                    extra["ISOLATED_289_CONTENT_DIR"], str(roots[("289", "CONTENT")]))
                                self.assertEqual(extra["RS2VM_BUN"], str(bun.resolve()))
                                for source_revision in ("274", "289"):
                                    for kind in ("ENGINE", "CONTENT"):
                                        self.assertEqual(
                                            extra[f"RS2VM_{kind}_{source_revision}"],
                                            str(roots[(source_revision, kind)]),
                                        )

    def test_post_adr_289_lanes_default_289_assets_to_pristine_engine(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree = root / "post-adr"
            generator = tree / "tools" / "local-data" / "build.py"
            generator.parent.mkdir(parents=True)
            generator.write_text("# generator\n", encoding="utf-8")
            pack = tree / "target" / "local-data" / "nav" / "289" / "274bot.navpack"
            pack.parent.mkdir(parents=True)
            pack.write_bytes(b"pack")
            pack.with_suffix(".navflags").write_bytes(b"flags")
            pristine = root / "engine-pristine"
            engine_289 = pristine / "engine"
            content_289 = pristine / "content"
            engine_289.mkdir(parents=True)
            content_289.mkdir()
            engine_274 = root / "engine-274"
            content_274 = root / "content-274"
            engine_274.mkdir()
            content_274.mkdir()
            bun = root / "bun"
            bun.write_text("#!/bin/sh\n", encoding="utf-8")
            with mock.patch.object(rn, "REVISION", "289"):
                with mock.patch.object(rn, "ENGINE_PRISTINE", pristine):
                    with mock.patch.dict(os.environ, {
                            "NIGHTLY_GAME_DATA_274_ENGINE": str(engine_274),
                            "NIGHTLY_GAME_DATA_274_CONTENT": str(content_274),
                            "NIGHTLY_GAME_DATA_289_ENGINE": "",
                            "NIGHTLY_GAME_DATA_289_CONTENT": "",
                            "BUN_EXECUTABLE": str(bun),
                    }):
                        env = rn.lane_asset_env(tree)
        self.assertEqual(env["RS2VM_ENGINE_289"], str(engine_289.resolve()))
        self.assertEqual(env["RS2VM_CONTENT_289"], str(content_289.resolve()))
        self.assertEqual(env["RS2VM_ENGINE_274"], str(engine_274.resolve()))
        self.assertEqual(env["RS2VM_CONTENT_274"], str(content_274.resolve()))

    def test_pre_adr_test_lanes_keep_the_reference_fixture(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp) / "pre-adr"
            tree.mkdir()
            fixture = Path(tmp) / "274bot-289-v19.navpack"
            with mock.patch.object(rn, "NAV_FIXTURE", fixture):
                env = rn.lane_asset_env(tree)
        for key in ("NAV_PACK", "WORLD_NAV_PACK", "NAV_ARRIVAL_PACK"):
            self.assertEqual(env[key], str(fixture))
        for revision in ("274", "289"):
            for kind in ("ENGINE", "CONTENT"):
                self.assertNotIn(f"RS2VM_{kind}_{revision}", env)
        self.assertNotIn("RS2VM_BUN", env)

    def test_post_adr_missing_pack_or_flags_uses_generator_diagnostic(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp) / "post-adr"
            generator = tree / "tools" / "local-data" / "build.py"
            generator.parent.mkdir(parents=True)
            generator.write_text("# generator\n", encoding="utf-8")
            pack = tree / "target" / "local-data" / "nav" / "289" / "274bot.navpack"
            with mock.patch.object(rn, "REVISION", "289"):
                with self.assertRaisesRegex(
                        RuntimeError,
                        f"local-data generator omitted required output: {re.escape(str(pack))}"):
                    rn.lane_asset_env(tree)
                pack.parent.mkdir(parents=True)
                pack.write_bytes(b"pack")
                flags = pack.with_suffix(".navflags")
                with self.assertRaisesRegex(
                        RuntimeError,
                        f"local-data generator omitted required output: {re.escape(str(flags))}"):
                    rn.lane_asset_env(tree)

    def test_post_adr_missing_exact_revision_root_uses_exact_root_diagnostic(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree = root / "post-adr"
            generator = tree / "tools" / "local-data" / "build.py"
            generator.parent.mkdir(parents=True)
            generator.write_text("# generator\n", encoding="utf-8")
            pack = tree / "target" / "local-data" / "nav" / "274" / "274bot.navpack"
            pack.parent.mkdir(parents=True)
            pack.write_bytes(b"pack")
            pack.with_suffix(".navflags").write_bytes(b"flags")
            engine_274 = root / "engine-274"
            content_274 = root / "content-274"
            engine_274.mkdir()
            content_274.mkdir()
            with mock.patch.object(rn, "REVISION", "274"):
                with mock.patch.object(rn, "ENGINE_PRISTINE", root / "unused-pristine"):
                    with mock.patch.dict(os.environ, {
                            "NIGHTLY_GAME_DATA_274_ENGINE": str(engine_274),
                            "NIGHTLY_GAME_DATA_274_CONTENT": str(content_274),
                            "NIGHTLY_GAME_DATA_289_ENGINE": "",
                            "NIGHTLY_GAME_DATA_289_CONTENT": "",
                    }):
                        with self.assertRaisesRegex(
                                RuntimeError, "missing local-data input GAME_DATA_289_ENGINE"):
                            rn.lane_asset_env(tree)


class SeedLaneHomeTests(unittest.TestCase):
    def make_snapshot(self, root: Path, name: str) -> Path:
        snap = root / name
        snap.mkdir(parents=True)
        (snap / "versionlist").write_bytes(b"v")
        (snap / "config").write_bytes(b"c")
        return snap

    def test_seeds_from_the_nightly_snapshot_folder(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_snapshot(root / "nav-snapshot", "0123456789abcdef")
            home = root / "home"
            copied = rn.seed_lane_home(home, root / "nav-snapshot", root / "no-fallback")
            self.assertEqual(copied, 1)
            seeded = home / ".274bot" / "unpack" / "0123456789abcdef" / "versionlist"
            self.assertTrue(seeded.is_file())

    def test_falls_back_to_the_runner_users_unpack_289(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.make_snapshot(root / "unpack-289", "37214163f1e6ceca")
            (root / "unpack-289" / "not-a-snapshot").mkdir(parents=True)
            home = root / "home"
            copied = rn.seed_lane_home(home, root / "empty", root / "unpack-289")
            self.assertEqual(copied, 1)
            seeded = home / ".274bot" / "unpack" / "37214163f1e6ceca" / "config"
            self.assertTrue(seeded.is_file())
            self.assertFalse((home / ".274bot" / "unpack" / "not-a-snapshot").exists())


class CellCapTests(unittest.TestCase):
    def test_long_cells_keep_a_cap_above_their_proven_walls(self):
        # 2026-10-21 summary.json wall: jive_kbd 2543.0 s (Linux verdict).
        self.assertGreater(rn.cell_cap_s("jive_kbd"), 2543)
        self.assertEqual(rn.cell_cap_s("walk"), rn.CELL_CAP_S)

    def test_queue_cap_outlasts_its_scenario_deadline(self):
        # A cap at or below the scenario deadline turns every failing queue run
        # into an outer-cap TIMEOUT with no verdict (Windows 2026-11-12).
        self.assertGreater(rn.cell_cap_s("quester_queue"), rn.QUESTER_QUEUE_DEADLINE_S + 15)

    def test_queue_deadline_matches_the_scenario_source(self):
        source = Path(__file__).resolve().parents[2] / "crates/scenario/src/scenarios/quester.rs"
        if not source.is_file():
            self.skipTest("runner copy without the product tree (self-update sandbox)")
        match = re.search(r"QUEUE_DEADLINE: Duration = Duration::from_secs\((\d+)\)", source.read_text())
        self.assertIsNotNone(match)
        self.assertEqual(int(match.group(1)), rn.QUESTER_QUEUE_DEADLINE_S)

    def test_parse_cell_caps_overrides_and_refuses_bad_entries(self):
        caps = rn.parse_cell_caps("jive_kbd=4000, other=900", {"jive_kbd": 3600})
        self.assertEqual(caps, {"jive_kbd": 4000, "other": 900})
        self.assertEqual(rn.parse_cell_caps("", {"a": 1}), {"a": 1})
        for bad in ("jive_kbd", "jive_kbd=soon", "jive_kbd=0", "=10"):
            with self.subTest(entry=bad):
                with self.assertRaises(ValueError):
                    rn.parse_cell_caps(bad, {})


class ReceiptTests(unittest.TestCase):
    @staticmethod
    def receipt(outcome: str, scenario: str = "cell") -> dict:
        return {
            "scenario": scenario,
            "outcome": outcome,
            "ticks": 58,
            "message": "engine patch missing",
            "predicate": "ingame_scene_2",
        }

    def test_find_receipt_accepts_supported_live_outcomes(self):
        for outcome in ("PASS", "FAIL", "UNAVAILABLE"):
            with self.subTest(outcome=outcome):
                receipt = self.receipt(outcome)
                record = json.dumps(receipt, separators=(",", ":"))
                self.assertEqual(rn.find_receipt(f"FAIL: live cell {record}", "cell"), receipt)

    def test_find_receipt_ignores_other_cells_and_unknown_outcomes(self):
        records = (
            json.dumps(self.receipt("UNAVAILABLE", scenario="other"), separators=(",", ":")),
            json.dumps(self.receipt("NOT_RUN"), separators=(",", ":")),
        )
        self.assertIsNone(rn.find_receipt("\n".join(records), "cell"))

    def test_file_scenario_receipt_under_hyphenated_scenario_is_a_clean_pass(self):
        # The file scenario prints its receipt under the scenario id, which has
        # hyphens, not the cell name, and the receipt has no top-level ticks.
        receipt = {
            "format": "luau-file-scenario/v1",
            "plan_id": 1,
            "scenario": "file-seams-r289",
            "case": "walk-and-subject",
            "outcome": "PASS",
            "failure": None,
        }
        stderr_text = ("tui-play: loading server profiles…\n"
                       f"PASS: file scenario receipt={json.dumps(receipt, separators=(',', ':'))}\n")
        result = rn.CellResult(cell="file_seams_r289", result="ERROR", branch="dev",
                               commit="880da40d0", platform="linux-x86_64")
        rn.apply_cell_outcome(result, "file_seams_r289", "tui", stderr_text, stderr_text, "",
                              False, False, 1200)
        self.assertEqual(result.result, "PASS")
        self.assertIsNone(result.ticks)
        self.assertIsNone(result.first_failure)
        self.assertEqual(result.receipt, receipt)

    def test_file_scenario_receipt_for_another_cell_is_not_this_cell(self):
        receipt = {"format": "luau-file-scenario/v1", "scenario": "file-seams-r290", "outcome": "PASS"}
        line = f"PASS: file scenario receipt={json.dumps(receipt, separators=(',', ':'))}"
        self.assertIsNone(rn.find_receipt(line, "file_seams_r289"))

    def test_unavailable_receipt_records_reason_without_failure(self):
        result = rn.CellResult(
            cell="cell",
            result="ERROR",
            branch="dev",
            commit="e9b575",
            platform="windows",
        )
        receipt = self.receipt("UNAVAILABLE")
        rn.record_receipt(result, receipt)
        self.assertEqual(result.result, "UNAVAILABLE")
        self.assertEqual(result.reason, "engine patch missing")
        self.assertIsNone(result.first_failure)
        self.assertEqual(result.ticks, 58)
        self.assertEqual(result.receipt, receipt)

    def apply_outcome(self, frontend: str, stderr_text: str, *, timed_out: bool = False) -> rn.CellResult:
        result = rn.CellResult(
            cell="cell",
            result="ERROR",
            branch="dev",
            commit="e9b575",
            platform="windows",
            frontend=frontend,
        )
        rn.apply_cell_outcome(result, "cell", frontend, stderr_text, stderr_text, "",
                              timed_out, False, 1200)
        return result

    def test_unavailable_line_wins_over_the_fail_verdict_in_each_frontend(self):
        # The lines each frontend prints for a missing engine patch, with
        # the JSON record damaged so only the fallback can read them.
        message = "UNAVAILABLE: engine patch tools/x.patch is not installed"
        for frontend, live_name in (("tui", "cell"), ("panel", "script_cell")):
            with self.subTest(frontend=frontend):
                stderr_text = (f"FAIL: live {live_name} {{\"scenario\":\"cell\",\"outcome\":\"UNAVAILABLE\"\n"
                               f"FAIL: {message}\n")
                result = self.apply_outcome(frontend, stderr_text)
                self.assertEqual(result.result, "UNAVAILABLE")
                self.assertEqual(result.reason, message)
                self.assertIsNone(result.first_failure)

    def test_panel_verdict_line_keeps_its_fail_without_a_receipt(self):
        result = self.apply_outcome("panel", "FAIL: live script_cell {damaged\n")
        self.assertEqual(result.result, "FAIL")
        self.assertEqual(result.reason, "verdict line without a parsable JSON record")
        self.assertIn("FAIL: live script_cell", result.first_failure)

    def test_timeout_names_the_cap_that_ran(self):
        result = self.apply_outcome("tui", "289bot: still working\n", timed_out=True)
        self.assertEqual(result.result, "TIMEOUT")
        self.assertIn("runner cap 1200s reached", result.first_failure)

    def test_cell_catalog_card_requires_one_witness_and_a_successful_json_receipt(self):
        base = rn.CellResult("", "NOT_RUN", "dev", "e9b575", "test")
        card = {"name": "GnomeMagicChopper", "sha256": hashlib.sha256(b"entry").hexdigest()}
        witness = json.dumps(card) + "\n"
        for outcome, exit_code, note, proved in (
            ("PASS", 0, witness, True),
            ("PASS", 0, witness * 2, False),
            ("PASS", 0, "", False),
            ("PASS", 1, witness, False),
            ("FAIL", 1, witness, False),
            (None, 0, witness, False),
        ):
            with self.subTest(outcome=outcome, exit_code=exit_code, note=note), \
                    tempfile.TemporaryDirectory() as temp:
                root = Path(temp)

                def run_tui(_cmd, env, _cwd, stderr, _cap):
                    stderr.touch()
                    if note:
                        Path(env["BOT_LIVE_CATALOG_WITNESS"]).write_text(note, encoding="utf-8")
                    result = self.receipt(outcome)
                    # A JSON line printed by the child does not attest a card.
                    result["catalog_card"] = card
                    output = (json.dumps(result, separators=(",", ":")) if outcome
                              else "PASS: live cell")
                    return exit_code, False, output, False

                with mock.patch.object(rn, "note_quiet_lock", return_value=False), \
                        mock.patch.object(rn, "run_tui", side_effect=run_tui):
                    cell = rn.run_cell("cell", "tui", root / "tui-play", root / "results",
                                       root / "work", base, time.monotonic() + 30)
                path = root / "results" / "cells" / "cell" / "receipt.json"
                self.assertEqual(rn.cell_row(cell).get("catalog_card"), card if proved else None)
                if outcome:
                    receipt = json.loads(path.read_text(encoding="utf-8"))
                    self.assertEqual(receipt.get("catalog_card"), card if proved else None)
                else:
                    self.assertFalse(path.exists())

    def test_clean_catalog_identity_matches_qualification_path_and_byte_order(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            scripts = root / "src" / "bot" / "scripts"
            (scripts / "Card").mkdir(parents=True)
            (scripts / "Card.ts").write_bytes(b"entry\r\n")
            (scripts / "Card" / "Util.ts").write_bytes(b"sibling\n")
            commit = "b" * 40
            git_results = [str(root), commit, ""]

            def git(*_args, **_kwargs):
                return mock.Mock(stdout=git_results.pop(0))

            with mock.patch.object(rn, "run", side_effect=git):
                identity = rn.catalog_proof_identity(root)
                # Rust Path ordering sorts components, so Card/Util.ts precedes Card.ts.
                expected = hashlib.sha256(b"Card/Util.ts\0sibling\n\0Card.ts\0entry\r\n\0")
                self.assertEqual(identity, {"commit": commit, "clean": True,
                                            "sha256": expected.hexdigest()})
                git_results.extend([str(root), commit, " M src/bot/scripts/Card.ts\0"])
                self.assertIsNone(rn.catalog_proof_identity(root))
                git_results.extend([str(root.parent), commit, ""])
                self.assertIsNone(rn.catalog_proof_identity(root))



class EnginePreflightTests(unittest.TestCase):
    EXPECTED = "5f8a00094e8eb02dd00d703e99a073071d0349a8731f43dffa0bdaae36fa6c69"
    RESPONSE = bytes.fromhex(
        "00000000de5b33456026f8fe075503099a13636eca2717bd368f17921b1fb6b2a7129379cbff3b0d"
    )

    def run_check(self, *, body=None, error=None):
        opener = mock.Mock()
        if error is None:
            response = mock.MagicMock()
            response.__enter__.return_value = response
            response.read.return_value = body
            opener.open.return_value = response
        else:
            opener.open.side_effect = error

        with mock.patch.object(rn.urllib.request, "build_opener", return_value=opener), \
                mock.patch.object(rn.socket, "create_connection") as create_connection, \
                mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"), \
                mock.patch.object(rn, "GAME_PORT", 47594), \
                mock.patch.object(rn, "HTTP_PORT", 3080), \
                mock.patch.object(rn, "ENGINE_LABEL", "Engine B"), \
                mock.patch.object(rn, "ENGINE_CRC_SHA256", self.EXPECTED):
            game_socket = mock.Mock()
            create_connection.return_value = game_socket
            result = rn.engine_check()
        return result + (create_connection, game_socket, opener)

    def test_approved_engine_b_identity_passes(self):
        self.assertEqual(hashlib.sha256(self.RESPONSE).hexdigest(), self.EXPECTED)
        ok, detail, connect, game_socket, opener = self.run_check(body=self.RESPONSE)
        self.assertTrue(ok)
        self.assertIn("Engine B at 127.0.0.1:47594/3080", detail)
        self.assertIn("sha256 5f8a00094e8eb02d", detail)
        opener.open.assert_called_once_with("http://127.0.0.1:3080/crc", timeout=15)
        connect.assert_called_once_with(("127.0.0.1", 47594), timeout=15)
        game_socket.close.assert_called_once()

    def test_wrong_digest_is_an_identity_mismatch(self):
        body = self.RESPONSE[:-1] + bytes((self.RESPONSE[-1] ^ 1,))
        ok, detail, connect, _game_socket, _opener = self.run_check(body=body)
        self.assertFalse(ok)
        self.assertIn("identity mismatch", detail)
        with mock.patch.object(rn, "ENGINE_LABEL", "Engine B"):
            reason = rn.remote_engine_failure(detail)
        self.assertIn("Engine B identity mismatch", reason)
        self.assertNotIn("not reachable", reason)
        connect.assert_not_called()

    def test_wrong_length_is_an_identity_mismatch(self):
        ok, detail, connect, _game_socket, _opener = self.run_check(body=self.RESPONSE[:-1])
        self.assertFalse(ok)
        self.assertIn("identity mismatch", detail)
        self.assertIn("39 bytes", detail)
        connect.assert_not_called()

    def test_connection_failure_is_not_an_identity_mismatch(self):
        ok, detail, connect, _game_socket, _opener = self.run_check(
            error=OSError("connection refused")
        )
        self.assertFalse(ok)
        self.assertIn("connection refused", detail)
        self.assertNotIn("identity mismatch", detail)
        with mock.patch.object(rn, "ENGINE_LABEL", "Engine B"):
            reason = rn.remote_engine_failure(detail)
        self.assertEqual(reason, f"Engine B not reachable: {detail}")
        connect.assert_not_called()


class RevisionDefaultsTests(unittest.TestCase):
    def test_289_defaults_keep_non_windows_identity_and_pin_windows_engine_b(self):
        linux = rn.revision_defaults("289", False)
        self.assertEqual(linux["profile"], "local-289")
        self.assertEqual(linux["unpack_dir"], "unpack-289")
        self.assertEqual(linux["run_suffix"], "")
        self.assertEqual(
            linux["engine_crc_sha256"],
            "687190c8ef08bb94a1422f4262d62bb7a76a55dfe0634ea43f0e63e0235dc623")
        windows = rn.revision_defaults("289", True)
        self.assertEqual(windows["run_suffix"], "-windows")
        self.assertEqual(
            windows["engine_crc_sha256"],
            "5f8a00094e8eb02dd00d703e99a073071d0349a8731f43dffa0bdaae36fa6c69")
        for job in ("main", "quest"):
            with self.subTest(job=job):
                settings = rn.job_defaults(job, True, "289", Path("C:/nightly"))
                self.assertEqual(settings["label"], "Engine B")
                self.assertEqual(settings["game_port"], 47594)
                self.assertEqual(settings["http_port"], 3080)

    def test_274_defaults_select_the_274_lane(self):
        linux = rn.revision_defaults("274", False)
        self.assertEqual(linux["profile"], "local-274")
        self.assertEqual(linux["unpack_dir"], "unpack")
        self.assertEqual(linux["run_suffix"], "-274")
        self.assertEqual(linux["engine_crc_sha256"], "")
        self.assertEqual(rn.revision_defaults("274", True)["run_suffix"], "-274-windows")

    def test_an_unknown_revision_is_refused(self):
        with self.assertRaises(ValueError):
            rn.revision_defaults("377", False)


class RevisionImportTests(unittest.TestCase):
    def import_constants(self, extra_env: dict) -> subprocess.CompletedProcess:
        env = {key: value for key, value in os.environ.items() if not key.startswith("NIGHTLY_")}
        env.update(extra_env)
        return subprocess.run(
            [sys.executable, "-c",
             "import run_nightly as r; print(r.REVISION, r.PROFILE, r.UNPACK_DIR, "
             "r.RUN_SUFFIX or '-', r.ENGINE_CRC_SHA256[:8] or '-')"],
            cwd=HERE, env=env, capture_output=True, text=True)

    @unittest.skipIf(os.name == "nt", "the 274 lane is a Linux guest")
    def test_the_default_revision_is_289(self):
        out = self.import_constants({})
        self.assertEqual(out.returncode, 0, out.stderr)
        suffix = "-mac" if rn.IS_MAC else "-"
        self.assertEqual(out.stdout.split(), ["289", "local-289", "unpack-289", suffix, "687190c8"])

    @unittest.skipIf(os.name == "nt", "the 274 lane is a Linux guest")
    def test_revision_274_selects_the_lane(self):
        out = self.import_constants({"NIGHTLY_REVISION": "274"})
        self.assertEqual(out.returncode, 0, out.stderr)
        suffix = "-274-mac" if rn.IS_MAC else "-274"
        self.assertEqual(out.stdout.split(), ["274", "local-274", "unpack", suffix, "-"])

    def test_an_unknown_revision_stops_the_runner(self):
        out = self.import_constants({"NIGHTLY_REVISION": "377"})
        self.assertNotEqual(out.returncode, 0)
        self.assertIn("NIGHTLY_REVISION", out.stderr)

    def test_the_test_file_ignores_the_service_environment(self):
        env = dict(os.environ)
        env.update({"NIGHTLY_LATENCY_BANDS": "50,100,150",
                    "NIGHTLY_REVISION": "274",
                    "NIGHTLY_CELLS_FILE": "cells-274.conf"})
        out = subprocess.run(
            [sys.executable, "-c",
             "import test_run_nightly as t; print(t.rn.LATENCY_BANDS, t.rn.REVISION)"],
            cwd=HERE, env=env, capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertEqual(out.stdout.split(), ["[]", "289"])


class Revision377CellSkipTests(unittest.TestCase):
    def test_every_377_catalog_cell_is_skipped_in_the_289_sweep(self):
        # The nightly runs revisions 274 and 289 only. A 377 cell needs the
        # 377 engine inputs, so it must print as SKIP with a reason. Running it
        # on the 289 engine gave 0 ticks (2026-11-12 triage).
        tree = Path(__file__).resolve().parents[2]
        if not (tree / rn.CATALOG_RS).is_file():
            self.skipTest("runner copy without the product tree (self-update sandbox)")
        cells_377 = sorted(cell for cell in rn.catalog_cells(tree) if "377" in cell)
        self.assertTrue(cells_377)
        skips = rn.read_skips(rn.HERE / "skip.conf")
        for cell in cells_377:
            with self.subTest(cell=cell):
                self.assertIn(cell, skips)
                self.assertIn("377", skips[cell])


class CatalogCellsTests(unittest.TestCase):
    def catalog_cells(self, text):
        with tempfile.TemporaryDirectory() as temporary:
            tree = Path(temporary)
            catalog = tree / rn.CATALOG_RS
            catalog.parent.mkdir(parents=True)
            catalog.write_text(text, encoding="utf-8")
            return rn.catalog_cells(tree)

    def test_file_registry_names_follow_table_names_without_duplicates(self):
        names = self.catalog_cells(
            'const REGISTRY: &[Entry] = &[\n'
            '    Entry::new("walk"),\n'
            '    Entry::new("bank"),\n'
            '];\n'
            'const FILE_REGISTRY: &[FileEntry] = &[\n'
            '    FileEntry { name: "walk", file_name: "walk.luau", source: "" },\n'
            '    FileEntry { name: "file_walk", file_name: "file_walk.luau", source: "" },\n'
            '];\n'
        )
        self.assertEqual(names, ["walk", "bank", "file_walk"])

    def test_legacy_catalog_without_file_registry_keeps_table_names(self):
        names = self.catalog_cells(
            'const REGISTRY: &[Entry] = &[\n'
            '    Entry::new("walk"),\n'
            '    Entry::fallible("bank", bank),\n'
            '];\n'
        )
        self.assertEqual(names, ["walk", "bank"])

    def test_file_registry_entry_count_mismatch_fails_loudly(self):
        with self.assertRaisesRegex(RuntimeError, "FILE_REGISTRY"):
            self.catalog_cells(
                'const REGISTRY: &[Entry] = &[\n'
                '    Entry::new("walk"),\n'
                '];\n'
                'const FILE_REGISTRY: &[FileEntry] = &[\n'
                '    FileEntry { file_name: "missing-name.luau", source: "" },\n'
                '];\n'
            )


class CellsFileTests(unittest.TestCase):
    def test_a_relative_cells_file_is_read_beside_the_script(self):
        self.assertEqual(rn.cells_file_path(None, "cells-274.conf"), rn.HERE / "cells-274.conf")
        self.assertEqual(rn.cells_file_path(Path("mine.conf"), "cells-274.conf"),
                         rn.HERE / "mine.conf")
        absolute = Path("/tmp/cells.conf") if os.name != "nt" else Path(r"C:\cells.conf")
        self.assertEqual(rn.cells_file_path(absolute, None), absolute)
        self.assertIsNone(rn.cells_file_path(None, None))
        self.assertIsNone(rn.cells_file_path(None, ""))

    def run_with_cells(self, only, only_exact):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)

        fake_update_tree = _fake_update_tree(["walk", "cook_bot"], "b" * 40)

        patches = [
            mock.patch.object(rn, "ROOT", root),
            mock.patch.object(rn, "CATALOG", root / "rs2b0t"),
            mock.patch.object(rn, "JOB", "main"),
            mock.patch.object(rn, "FRESH_TREES", False),
            mock.patch.object(rn, "update_tree", fake_update_tree),
            mock.patch.object(rn, "log", lambda _message: None),
        ]
        for patch in patches:
            patch.start()
        try:
            run_dir = rn.run_branch("dev", 1, only, None, unavailable="test night off",
                                    only_exact=only_exact,
                                    cells_file="cells-274.conf" if only_exact else None)
        finally:
            for patch in patches:
                patch.stop()
        return json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))

    def test_a_cells_file_name_outside_the_catalog_fails_the_run(self):
        summary = self.run_with_cells(["walk", "nope"], only_exact=True)
        self.assertIn("names not in the catalog: nope", summary["build"]["error"])
        self.assertEqual([row["cell"] for row in summary["cells"]], ["walk"])
        self.assertEqual(summary["revision"], 289)
        self.assertEqual(summary["cells_file"], "cells-274.conf")

    def test_a_hand_cell_list_still_drops_unknown_names_quietly(self):
        summary = self.run_with_cells(["walk", "nope"], only_exact=False)
        self.assertIsNone(summary["build"]["error"])
        self.assertEqual([row["cell"] for row in summary["cells"]], ["walk"])
        self.assertIsNone(summary["cells_file"])


class LocalDataRunnerTests(unittest.TestCase):
    def test_recipe_catalog_is_required_before_caching_local_data(self):
        # The acquisition planner embeds this generated file, so a cache without it must not be stored.
        self.assertIn(
            Path("crates/api/data/game-data/289/recipes.json"),
            rn.LOCAL_DATA_REQUIRED_OUTPUTS,
        )

    def test_bank_access_facts_are_required_before_caching_local_data(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree = root / "tree"
            for relative in rn.LOCAL_DATA_REQUIRED_OUTPUTS:
                output = tree / relative
                output.parent.mkdir(parents=True, exist_ok=True)
                output.write_text("generated\n", encoding="utf-8")
            nav_outputs = {
                relative.as_posix()
                for relative in rn.LOCAL_DATA_REQUIRED_OUTPUTS
                if relative.as_posix().startswith("target/local-data/nav/")
            }
            self.assertEqual(
                nav_outputs,
                {
                    f"target/local-data/nav/{revision}/{name}"
                    for revision in ("274", "289")
                    for name in ("274bot.navpack", "274bot.navflags")
                },
            )
            bank_files = [
                Path(f"crates/api/data/game-data/{revision}/bank_npcs.json")
                for revision in ("274", "289")
            ]
            for relative in bank_files:
                self.assertIn(relative, rn.LOCAL_DATA_REQUIRED_OUTPUTS)
                output = tree / relative
                output.unlink()
                with self.assertRaisesRegex(RuntimeError, "omitted required output: .*bank_npcs.json"):
                    rn._store_local_data_cache(root / "cache" / "entry", tree, "identity")
                output.write_text("generated\n", encoding="utf-8")
            rn._store_local_data_cache(root / "cache" / "entry", tree, "identity")
            for relative in bank_files:
                self.assertTrue((root / "cache" / "entry" / "outputs" / relative).is_file())

    def make_inputs(self, root: Path):
        tree = root / "tree"
        for relative, contents in (
            ("tools/local-data/build.py", "generator\n"),
            ("tools/game-data/generate.ts", "source\n"),
            ("crates/api/src/lib.rs", "source\n"),
            ("Cargo.toml", "workspace\n"),
            ("Cargo.lock", "lock\n"),
            ("rust-toolchain.toml", "toolchain\n"),
            (".cargo/config.toml", "config\n"),
        ):
            path = tree / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents, encoding="utf-8")
        catalog = root / "catalog"
        catalog.mkdir()
        (catalog / "catalog.rs").write_text("catalog\n", encoding="utf-8")
        inputs = {}
        for revision in ("274", "289"):
            for kind in ("ENGINE", "CONTENT"):
                path = root / "inputs" / revision / kind.lower()
                path.mkdir(parents=True)
                (path / "input.txt").write_text(f"{revision}-{kind}\n", encoding="utf-8")
                inputs[f"NIGHTLY_GAME_DATA_{revision}_{kind}"] = str(path)
        return tree, catalog, inputs

    def test_generation_precedes_cargo_and_cache_tracks_both_exact_inputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, catalog, inputs = self.make_inputs(root)
            generated = Path("tools/game-data/gather-sites-hidden.json")
            events = []

            def fake_run(args, *, cwd, env, log_to, timeout):
                self.assertEqual(args, [sys.executable, "tools/local-data/build.py"])
                self.assertEqual(cwd, tree)
                self.assertEqual(
                    Path(env["GAME_DATA_274_ENGINE"]).resolve(),
                    Path(inputs["NIGHTLY_GAME_DATA_274_ENGINE"]).resolve())
                self.assertEqual(
                    Path(env["GAME_DATA_289_CONTENT"]).resolve(),
                    Path(inputs["NIGHTLY_GAME_DATA_289_CONTENT"]).resolve())
                self.assertTrue(timeout > 0)
                output = cwd / generated
                output.parent.mkdir(parents=True, exist_ok=True)
                output.write_text(f"generation {events.count('generate') + 1}\n", encoding="utf-8")
                with Path(log_to).open("a", encoding="utf-8") as log_file:
                    log_file.write("generator completed\n")
                events.append("generate")

            def fake_cargo(*_args, **_kwargs):
                events.append("cargo")
                return {"tui": "tui-harness"}

            build_log = root / "logs/build.log"
            build_log.parent.mkdir()
            patches = [
                mock.patch.dict(os.environ, inputs),
                mock.patch.object(rn, "REVISION", 289),
                mock.patch.object(rn, "ROOT", root / "runner"),
                mock.patch.object(rn, "CATALOG", catalog),
                mock.patch.object(rn, "LOCAL_DATA_OUTPUTS", (generated,)),
                mock.patch.object(rn, "LOCAL_DATA_REQUIRED_OUTPUTS", (generated,)),
                mock.patch.object(rn, "step_deadline", return_value=time.monotonic() + 600),
                mock.patch.object(rn, "frontend_packages", return_value=["tui"]),
                mock.patch.object(rn, "snapshot_ready", return_value=True),
                mock.patch.object(rn, "cargo_frontends", side_effect=fake_cargo),
                mock.patch.object(rn, "run", side_effect=fake_run),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                rn.build(tree, root / "target", root / "run", build_log)
                self.assertEqual(events, ["generate", "cargo"])

                rn.prepare_build_data(tree, root / "target", build_log, 600)
                self.assertEqual(events, ["generate", "cargo"])
                self.assertIn("generation 1", (tree / generated).read_text(encoding="utf-8"))

                Path(inputs["NIGHTLY_GAME_DATA_274_ENGINE"], "input.txt").write_text(
                    "changed exact revision 274 input\n", encoding="utf-8")
                rn.prepare_build_data(tree, root / "target", build_log, 600)
                self.assertEqual(events, ["generate", "cargo", "generate"])
                self.assertIn("generation 2", (tree / generated).read_text(encoding="utf-8"))
            finally:
                for patch in reversed(patches):
                    patch.stop()

    def test_generator_failure_message_reaches_the_build_log_and_error(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, catalog, inputs = self.make_inputs(root)
            generated = Path("tools/game-data/gather-sites-hidden.json")
            build_log = root / "logs/build.log"
            build_log.parent.mkdir()

            def failed_run(args, *, log_to, **_kwargs):
                with Path(log_to).open("a", encoding="utf-8") as log_file:
                    log_file.write("generator: missing exact server map\n")
                raise subprocess.CalledProcessError(7, args)

            patches = [
                mock.patch.dict(os.environ, inputs),
                mock.patch.object(rn, "REVISION", 289),
                mock.patch.object(rn, "ROOT", root / "runner"),
                mock.patch.object(rn, "CATALOG", catalog),
                mock.patch.object(rn, "LOCAL_DATA_OUTPUTS", (generated,)),
                mock.patch.object(rn, "LOCAL_DATA_REQUIRED_OUTPUTS", (generated,)),
                mock.patch.object(rn, "step_deadline", return_value=time.monotonic() + 600),
                mock.patch.object(rn, "frontend_packages", return_value=["tui"]),
                mock.patch.object(rn, "snapshot_ready", return_value=True),
                mock.patch.object(rn, "cargo_frontends", side_effect=AssertionError("Cargo ran")),
                mock.patch.object(rn, "run", side_effect=failed_run),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                with self.assertRaises(RuntimeError) as error:
                    rn.build(tree, root / "target", root / "run", build_log)
            finally:
                for patch in reversed(patches):
                    patch.stop()

            self.assertIn("generator: missing exact server map", str(error.exception))
            self.assertIn("generator: missing exact server map",
                          build_log.read_text(encoding="utf-8"))

    def test_missing_other_revision_inputs_names_both_exact_roots(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            engine = root / "274-engine"
            content = root / "274-content"
            engine.mkdir()
            content.mkdir()
            with mock.patch.object(rn, "REVISION", 274), mock.patch.dict(
                os.environ,
                {
                    "NIGHTLY_GAME_DATA_274_ENGINE": str(engine),
                    "NIGHTLY_GAME_DATA_274_CONTENT": str(content),
                },
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as error:
                    rn.local_data_environment(root / "tree", root / "target")
            message = str(error.exception)
            self.assertIn("GAME_DATA_289_ENGINE, GAME_DATA_289_CONTENT", message)
            self.assertIn("exact revision-289 engine and content roots", message)
            self.assertIn("NIGHTLY_GAME_DATA_289_ENGINE and NIGHTLY_GAME_DATA_289_CONTENT", message)

    def test_local_data_catalog_binding_follows_build_uses_catalog(self):
        # Opus R1 #4: the tree's own tree_entry.py decides whether its local-data
        # build still reads the rs2b0t catalog. A legacy tree and a contract-v1
        # tree whose describe predates the field must keep RS2B0T (and the catalog
        # in the identity hash); only an explicit build_uses_catalog=false frees a
        # tree from it. Checking tree_entry.py existence alone would break the
        # e73ffd150/bbed53c22 trees, which ship the contract but still need RS2B0T.
        older = ("import json\n"
                 "print(json.dumps({'contract': 1, 'frontends': {}, 'cell_caps_s': {}}))\n")
        current = ("import json\n"
                   "print(json.dumps({'contract': 1, 'build_uses_catalog': False}))\n")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, catalog, inputs = self.make_inputs(root)
            target = root / "target"
            entry = tree / "tools" / "nightly" / "tree_entry.py"

            def environment_for():
                with mock.patch.object(rn, "CATALOG", catalog), mock.patch.dict(
                        os.environ, inputs, clear=True):
                    return rn.local_data_environment(tree, target)

            # Case 1 - legacy tree, no tree_entry.py: still reads the catalog.
            environment = environment_for()
            self.assertEqual(environment["RS2B0T"], str(catalog))
            legacy_identity = rn.local_data_identity(tree, environment)

            # Case 2 - contract-v1 tree whose describe predates the field: the
            # field is absent, so it defaults to True and RS2B0T stays. The
            # generator sources never include tree_entry.py, so the fingerprint
            # is unchanged from the legacy tree.
            entry.parent.mkdir(parents=True, exist_ok=True)
            entry.write_text(older, encoding="utf-8")
            environment = environment_for()
            self.assertEqual(environment["RS2B0T"], str(catalog))
            self.assertEqual(rn.local_data_identity(tree, environment), legacy_identity)

            # Case 3 - an explicit build_uses_catalog=false frees the tree: RS2B0T
            # is not staged, so the catalog drops out of the identity hash.
            entry.write_text(current, encoding="utf-8")
            environment = environment_for()
            self.assertNotIn("RS2B0T", environment)
            current_identity = rn.local_data_identity(tree, environment)
            self.assertNotEqual(current_identity, legacy_identity)
            # Restoring RS2B0T by hand brings the catalog back into the hash,
            # proving the difference above came from the catalog binding alone.
            environment["RS2B0T"] = str(catalog)
            self.assertEqual(rn.local_data_identity(tree, environment), legacy_identity)


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class PurgedGameDataRestoreTests(unittest.TestCase):
    def make_tree(self, root: Path, *, second_commit: bool = False):
        tree = root / "tree"
        tree.mkdir()
        git("init", "-q", cwd=tree)
        git("config", "user.name", "nightly-test", cwd=tree)
        git("config", "user.email", "nightly@example.invalid", cwd=tree)
        source = tree / "source.txt"
        source.write_text("parent\n", encoding="utf-8")
        git("add", ".", cwd=tree)
        git("commit", "-qm", "parent", cwd=tree)
        parent = git("rev-parse", "HEAD", cwd=tree)
        if second_commit:
            source.write_text("head\n", encoding="utf-8")
            git("add", ".", cwd=tree)
            git("commit", "-qm", "head", cwd=tree)
        return tree, parent, git("rev-parse", "HEAD", cwd=tree)

    def write_archive(self, directory: Path, commit: str, *, digest=None,
                      parent_headers: tuple[str, ...] = (),
                      parent_file=None) -> Path:
        directory.mkdir(parents=True, exist_ok=True)
        archive_path = directory / f"{commit}.tar"
        payload = b'{"revision":274}\n'
        with tarfile.open(archive_path, "w") as bundle:
            for name in parent_headers:
                member = tarfile.TarInfo(name)
                member.type = tarfile.DIRTYPE
                member.mode = 0o755
                bundle.addfile(member)
            if parent_file is not None:
                member = tarfile.TarInfo(parent_file)
                member.mode = 0o644
                member.size = 1
                bundle.addfile(member, io.BytesIO(b"x"))
            member = tarfile.TarInfo("crates/api/data/game-data/274.json")
            member.mode = 0o644
            member.size = len(payload)
            bundle.addfile(member, io.BytesIO(payload))
        actual_digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        manifest_digest = digest or actual_digest
        (directory / "manifest.tsv").write_text(
            "ref\tnew\told\tfiles\tsha256\n"
            f"fixture\t{commit}\t{'0' * 40}\t1\t{manifest_digest}\n",
            encoding="utf-8",
        )
        (directory / "README.md").write_text("archive instructions\n", encoding="utf-8")
        return archive_path

    def test_archive_accepts_directory_headers_for_crates_parents(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, _parent, head = self.make_tree(root)
            archive_dir = root / "purged-data"
            self.write_archive(
                archive_dir, head, parent_headers=("crates", "crates/api")
            )

            selected = rn.restore_purged_game_data(tree, archive_dir)

            self.assertEqual(selected, head)
            self.assertTrue((tree / "crates/api/data/game-data/274.json").is_file())

    def test_archive_rejects_files_at_crates_parent_paths(self):
        for parent in ("crates", "crates/api"):
            with self.subTest(parent=parent), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                tree, _parent, head = self.make_tree(root)
                archive_dir = root / "purged-data"
                self.write_archive(archive_dir, head, parent_file=parent)

                with self.assertRaisesRegex(RuntimeError, "unsafe purged-data archive member"):
                    rn.restore_purged_game_data(tree, archive_dir)

    def test_pre_adr_tree_restores_head_archive_without_running_generator(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, _parent, head = self.make_tree(root)
            archive_dir = root / "purged-data"
            self.write_archive(archive_dir, head)
            build_log = root / "build.log"
            commands = []
            real_run = rn.run

            def track_run(args, **kwargs):
                commands.append(list(args))
                return real_run(args, **kwargs)

            with mock.patch.object(rn, "PURGED_DATA_DIR", archive_dir), mock.patch.object(
                rn, "run", side_effect=track_run
            ), mock.patch.object(rn, "log", lambda _message: None):
                rn.prepare_build_data(tree, root / "target", build_log, 600)

            self.assertFalse((tree / "tools/local-data/build.py").exists())
            self.assertEqual(
                (tree / "crates/api/data/game-data/274.json").read_bytes(),
                b'{"revision":274}\n',
            )
            self.assertFalse(any("tools/local-data/build.py" in args for args in commands))
            self.assertIn(f"restored pre-ADR-0019 data for commit {head}",
                          build_log.read_text(encoding="utf-8"))

    def test_selects_first_matching_ancestor_archive(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, parent, head = self.make_tree(root, second_commit=True)
            archive_dir = root / "purged-data"
            self.write_archive(archive_dir, parent)

            selected = rn.restore_purged_game_data(tree, archive_dir)

            self.assertEqual(selected, parent)
            self.assertNotEqual(selected, head)
            self.assertTrue((tree / "crates/api/data/game-data/274.json").is_file())

    def test_archive_sha256_mismatch_fails_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, _parent, head = self.make_tree(root)
            archive_dir = root / "purged-data"
            self.write_archive(archive_dir, head, digest="0" * 64)

            with self.assertRaisesRegex(RuntimeError, "archive SHA-256 mismatch"):
                rn.restore_purged_game_data(tree, archive_dir)

    def test_missing_matching_archive_names_tree_and_readme(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            tree, _parent, head = self.make_tree(root)
            archive_dir = root / "purged-data"
            archive_dir.mkdir()
            (archive_dir / "manifest.tsv").write_text(
                "ref\tnew\told\tfiles\tsha256\n"
                f"other\t{'f' * 40}\t{'0' * 40}\t1\t{'0' * 64}\n",
                encoding="utf-8",
            )
            (archive_dir / "README.md").write_text("archive instructions\n", encoding="utf-8")

            with self.assertRaises(RuntimeError) as error:
                rn.restore_purged_game_data(tree, archive_dir)

            self.assertIn(head, str(error.exception))
            self.assertIn(str(archive_dir / "README.md"), str(error.exception))


class ConfiguredInputTests(unittest.TestCase):
    def test_missing_inputs_write_complete_unavailable_verdicts_without_running(self):
        cases = (
            ("NIGHTLY_NAV_SNAPSHOT", "decoded", False),
            ("NIGHTLY_NAV_SNAPSHOT", "decoded", True),
            ("NIGHTLY_NAV_FIXTURE", "reference.navpack", False),
            ("NIGHTLY_NAV_FIXTURE", "reference.navpack", True),
            ("NIGHTLY_MULTIWAY_CSV", "multiway.csv", False),
            ("NIGHTLY_FROZEN_CATALOG", "frozen-catalog", False),
            ("NIGHTLY_CATALOGS_ROOT", "catalogs", False),
            ("NIGHTLY_INPUT_UNAVAILABLE", "host source", False),
        )
        for setting, relative, partial in cases:
            with self.subTest(setting=setting, partial=partial), \
                    tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                source = root / relative
                if partial:
                    if setting == "NIGHTLY_NAV_SNAPSHOT":
                        source.mkdir()
                    else:
                        source.write_bytes(b"pack without flags")
                value = (f"missing configured input NIGHTLY_MAC_MULTIWAY_CSV: {source}"
                         if setting == "NIGHTLY_INPUT_UNAVAILABLE" else str(source))
                patches = [
                    mock.patch.dict(os.environ, {setting: value}),
                    mock.patch.object(rn, "ROOT", root),
                    mock.patch.object(rn, "NAV_SNAPSHOT", root / "decoded"),
                    mock.patch.object(rn, "NAV_FIXTURE", root / "reference.navpack"),
                    mock.patch.object(rn, "CATALOG", root / "catalog"),
                    mock.patch.object(rn, "JOB", "main"),
                    mock.patch.object(rn, "LATENCY_BRANCH", "dev"),
                    mock.patch.object(rn, "STEPS", ["lanes", "panel", "tui"]),
                    mock.patch.object(rn, "FRESH_TREES", False),
                    mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                    mock.patch.object(rn, "ENGINE_MODE", "remote"),
                    mock.patch.object(rn, "guard_disk", return_value=None),
                    mock.patch.object(rn, "update_tree", return_value=("a" * 40, "a" * 9)),
                    mock.patch.object(rn, "catalog_cells", return_value=["walk"]),
                    mock.patch.object(rn, "read_skips", return_value={}),
                    mock.patch.object(rn, "note_quiet_lock", return_value=None),
                    mock.patch.object(rn, "lane_list",
                                      return_value=[("test-workspace", ["test"], {})]),
                    mock.patch.object(rn, "check_rs2b0t_api_drift",
                                      return_value={"status": "unavailable", "reason": "test"}),
                    mock.patch.object(rn, "log"),
                ]
                with contextlib.ExitStack() as stack:
                    for patch in patches:
                        stack.enter_context(patch)
                    actions = {
                        name: stack.enter_context(mock.patch.object(
                            rn, name, side_effect=AssertionError(
                                f"{name} ran with a missing configured input")))
                        for name in ("find_unchanged_run", "prepare_nightly_data", "build",
                                     "bootstrap_nav_snapshot", "engine_start", "run_lanes", "run_cells")
                    }
                    run_dir = rn.run_branch("dev", 1, None, None,
                                            latency_bands=[50], latency_cells=["walk"])
                for action in actions.values():
                    action.assert_not_called()
                missing = (source.with_suffix(".navflags")
                           if partial and setting == "NIGHTLY_NAV_FIXTURE" else source)
                summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
                self.assertIn(str(missing), summary["unavailable"])
                self.assertIn(setting if setting != "NIGHTLY_INPUT_UNAVAILABLE"
                              else "NIGHTLY_MAC_MULTIWAY_CSV", summary["unavailable"])
                self.assertFalse(summary["build"]["ran"])
                for section in ("lanes", "panel_cells", "cells", "latency_cells"):
                    self.assertTrue(summary[section], section)
                    for row in summary[section]:
                        self.assertEqual(row["result"], "UNAVAILABLE")
                        self.assertIn(str(missing), row["reason"])
                for relative_result in ("lanes/test-workspace", "panel-cells/walk",
                                        "cells/walk", "cells-latency/rtt50/walk"):
                    verdict = json.loads((run_dir / relative_result / "result.json").read_text())
                    self.assertEqual(verdict["result"], "UNAVAILABLE")
                    self.assertIn(str(missing), verdict["reason"])
                self.assertTrue((run_dir / "DONE").is_file())
                self.assertTrue((run_dir / "SHA256SUMS").is_file())
                self.assertIn("UNAVAILABLE", (run_dir / "summary.md").read_text())

    def test_configured_snapshot_is_never_bootstrapped_or_refreshed(self):
        for ready in (False, True):
            with self.subTest(ready=ready), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                snapshot = root / "configured-cache"
                build_log = root / "build.log"
                build_log.write_text("decoded navigation cache is stale\n", encoding="utf-8")
                with mock.patch.dict(os.environ, {"NIGHTLY_NAV_SNAPSHOT": str(snapshot)}), \
                        mock.patch.object(rn, "NAV_SNAPSHOT", snapshot), \
                        mock.patch.object(rn, "snapshot_ready", return_value=ready), \
                        mock.patch.object(rn, "prepare_nightly_data"), \
                        mock.patch.object(rn, "bootstrap_nav_snapshot") as bootstrap, \
                        mock.patch.object(rn, "cargo_frontends",
                                          side_effect=subprocess.CalledProcessError(1, ["cargo"])):
                    with self.assertRaises((RuntimeError, subprocess.CalledProcessError)):
                        rn.build(root / "tree", root / "target", root / "run", build_log)
                bootstrap.assert_not_called()


class BuildFailureTests(unittest.TestCase):
    def test_a_failed_build_writes_summary_and_done_without_starting_the_engine(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)

        fake_update_tree = _fake_update_tree(["walk", "cook_bot"], "b" * 40)

        def failing_build(_tree, _target, _run_dir, _build_log, *, data_prepared=False):
            raise RuntimeError("tested tree failed before the build")

        engine_starts: list = []
        patches = [
            mock.patch.object(rn, "ROOT", root),
            mock.patch.object(rn, "CATALOG", root / "rs2b0t"),
            mock.patch.object(rn, "STEPS", ["tui"]),
            mock.patch.object(rn, "REQUIRE_CONSOLE", False),
            mock.patch.object(rn, "FRESH_TREES", False),
            mock.patch.object(rn, "update_tree", fake_update_tree),
            mock.patch.object(rn, "build", failing_build),
            mock.patch.object(rn, "guard_disk", lambda _branch, _primary: None),
            mock.patch.object(rn, "engine_start",
                              lambda run_dir: engine_starts.append(run_dir) or (True, "started")),
            mock.patch.object(rn, "engine_stop", lambda _run_dir: None),
            mock.patch.object(rn, "log", lambda _message: None),
        ]
        for patch in patches:
            patch.start()
        try:
            run_dir = rn.run_branch("dev", 1, None, None, latency_bands=[])
        finally:
            for patch in patches:
                patch.stop()
        self.assertEqual(engine_starts, [])
        self.assertTrue((run_dir / "DONE").is_file())
        summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
        self.assertFalse(summary["build"]["ok"])
        self.assertTrue(summary["build"]["ran"])
        self.assertIn("failed before the build", summary["build"]["error"])
        self.assertEqual(summary["engine"]["status"], "not started (build failed)")
        self.assertTrue(summary["steps"]["tui"]["status"].startswith("not run: "))
        rows = {row["cell"]: row for row in summary["cells"]}
        self.assertEqual(sorted(rows), ["cook_bot", "walk"])
        for row in rows.values():
            self.assertEqual(row["result"], "NOT_RUN")
            self.assertIn("build failed", row["reason"])

    def test_missing_frontend_binary_writes_summary_and_done_without_engine(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)

        fake_update_tree = _fake_update_tree(["walk", "cook_bot"], "b" * 40)

        def empty_build(_tree, _target, _run_dir, _build_log, *, data_prepared=False):
            return {}

        engine_starts: list = []
        patches = [
            mock.patch.object(rn, "ROOT", root),
            mock.patch.object(rn, "CATALOG", root / "rs2b0t"),
            mock.patch.object(rn, "STEPS", ["tui"]),
            mock.patch.object(rn, "REQUIRE_CONSOLE", False),
            mock.patch.object(rn, "FRESH_TREES", False),
            mock.patch.object(rn, "update_tree", fake_update_tree),
            mock.patch.object(rn, "build", empty_build),
            mock.patch.object(rn, "guard_disk", lambda _branch, _primary: None),
            mock.patch.object(rn, "engine_start",
                              lambda run_dir: engine_starts.append(run_dir) or (True, "started")),
            mock.patch.object(rn, "engine_stop", lambda _run_dir: None),
            mock.patch.object(rn, "log", lambda _message: None),
        ]
        for patch in patches:
            patch.start()
        try:
            run_dir = rn.run_branch("dev", 1, None, None, latency_bands=[])
        finally:
            for patch in patches:
                patch.stop()
        self.assertEqual(engine_starts, [])
        self.assertTrue((run_dir / "DONE").is_file())
        summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
        self.assertFalse(summary["build"]["ok"])
        self.assertTrue(summary["build"]["ran"])
        self.assertEqual(
            summary["build"]["error"],
            "build did not produce required binary: tui-play",
        )
        self.assertEqual(summary["engine"]["status"], "not started (build failed)")
        self.assertTrue(summary["steps"]["tui"]["status"].startswith("not run: "))
        for row in summary["cells"]:
            self.assertEqual(row["result"], "NOT_RUN")
            self.assertIn("build failed", row["reason"])


class QuestJobTests(unittest.TestCase):
    def test_main_includes_quests_and_respects_selection_revision_and_opt_out(self):
        catalog = ["walk", "quester_path", "cook", "quester_hint"]
        only = ["quester_hint", "walk"]
        self.assertEqual(rn.select_job_cells(catalog, None, "main"), catalog)
        self.assertEqual(rn.select_job_cells(catalog, only, "main"), ["walk", "quester_hint"])
        self.assertEqual(rn.select_job_cells(catalog, None, "quest"), ["quester_path", "quester_hint"])
        with mock.patch.object(rn, "INCLUDE_QUESTS", False):
            self.assertEqual(rn.select_job_cells(catalog, only, "main"), ["walk"])
            self.assertEqual(rn.select_job_cells(catalog, only, "quest"), ["quester_hint"])
        with mock.patch.object(rn, "REVISION", "274"):
            self.assertEqual(rn.select_job_cells(catalog, None, "main"), ["walk", "cook"])

    def test_quest_job_uses_engine_q_and_distinct_run_identity(self):
        root = Path(tempfile.gettempdir()) / "nightly-job-defaults"
        main = rn.job_defaults("main", False, "289", root, mac=True)
        quest = rn.job_defaults("quest", False, "289", root, mac=True)
        self.assertEqual((main["host"], main["game_port"], main["http_port"]), ("127.0.0.1", 44594, 1080))
        self.assertEqual(main["run_suffix"], "-mac")
        self.assertEqual(main["tick_ms"], None)
        self.assertEqual((quest["host"], quest["game_port"], quest["http_port"]), ("127.0.0.1", 44694, 1180))
        self.assertEqual(quest["profile"], "local-289q")
        self.assertEqual(quest["run_suffix"], "-mac-quest")
        self.assertNotEqual(main["name_prefix"], quest["name_prefix"])
        self.assertEqual(quest["tick_ms"], 300)

    def test_windows_quest_stays_on_engine_b_without_the_tick_override(self):
        quest = rn.job_defaults("quest", True, "289", Path(tempfile.gettempdir()))
        self.assertEqual((quest["game_port"], quest["http_port"], quest["label"]), (47594, 3080, "Engine B"))
        self.assertEqual(quest["tick_ms"], None)

    def test_isolated_cells_keep_the_configured_guest_root_without_other_host_environment(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with mock.patch.object(rn, "ISOHOME", "/tmp/isohome"), \
                    mock.patch.dict(os.environ, {"ISOHOME_ROOT": str(root / "isohome"),
                                                 "UNRELATED_SECRET": "not-for-the-cell"}):
                env = rn.cell_env(root / "home", root / "tmp", root / "evidence", "walk", "nm")

            self.assertEqual(env["ISOHOME_ROOT"], str(root / "isohome"))
            self.assertEqual(env["ISOHOME_DIR"], str(root / "home"))
            self.assertEqual(env["BOT_NAV_SNAPSHOT_ROOT"], str(rn.NAV_SNAPSHOT))
            self.assertNotIn("UNRELATED_SECRET", env)

    def test_only_the_non_windows_quest_cell_environment_gets_300_ms(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            args = (root / "home", root / "tmp", root / "evidence", "quester_path", "nq")
            with mock.patch.object(rn, "JOB_DEFAULTS", {"tick_ms": None}), \
                    mock.patch.dict(os.environ, {"QUESTER_TICK_MS": "300"}):
                main_env = rn.cell_env(*args)
                lane = rn.lane_env(root / "home", root / "tmp", root / "target", {})
            self.assertNotIn("QUESTER_TICK_MS", main_env)
            self.assertNotIn("QUESTER_TICK_MS", lane)
            with mock.patch.object(rn, "JOB_DEFAULTS", {"tick_ms": 300}):
                quest_env = rn.cell_env(*args)
            self.assertEqual(quest_env["QUESTER_TICK_MS"], "300")


    def test_quest_cell_uses_cli_endpoint_flags_without_legacy_servers_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "home"
            with mock.patch.object(rn, "IS_WINDOWS", False), \
                    mock.patch.object(rn, "ENGINE_MODE", "local"), \
                    mock.patch.object(rn, "JOB", "quest"), \
                    mock.patch.object(rn, "PROFILE", "local-289q"), \
                    mock.patch.object(rn, "REVISION", "289"), \
                    mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"), \
                    mock.patch.object(rn, "GAME_PORT", 44694), \
                    mock.patch.object(rn, "HTTP_PORT", 1180), \
                    mock.patch.object(rn, "JOB_DEFAULTS", {"tick_ms": 300}):
                env = rn.cell_env(home, root / "tmp", root / "evidence", "quester_path", "nq")
                cmd = rn.tui_cmd(Path("tui-play"), "quester_path")

            self.assertEqual(env["QUESTER_TICK_MS"], "300")
            self.assertEqual(env["HOME"], str(home))
            self.assertEqual(env["TMPDIR"], str(root / "tmp"))
            self.assertFalse((home / ".274bot" / "servers.json").exists())
            self.assertIn("--profile", cmd)
            self.assertEqual(cmd[cmd.index("--profile") + 1], "local-289")
            self.assertEqual(cmd[cmd.index("--port") + 1], "44694")
            self.assertEqual(cmd[cmd.index("--http-port") + 1], "1180")
    def test_windows_quest_cell_env_uses_engine_b_without_custom_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "home"
            with mock.patch.object(rn, "IS_WINDOWS", True), \
                    mock.patch.object(rn, "JOB", "quest"), \
                    mock.patch.object(rn, "PROFILE", "local-289"), \
                    mock.patch.object(rn, "JOB_DEFAULTS", {"tick_ms": None}):
                env = rn.cell_env(home, root / "tmp", root / "evidence", "quester_cook", "wq")

            self.assertNotIn("QUESTER_TICK_MS", env)
            self.assertFalse((home / ".274bot" / "servers.json").exists())


class PlainSweepTests(unittest.TestCase):
    def test_input_dependent_catalog_scenarios_leave_the_plain_sweep(self):
        """Every fallible factory needs runtime inputs the sweep cannot pass.

        The catalog marks them `Entry::fallible`; a plain sweep has no cell
        inputs, so each one must be in skip.conf and say which input it needs.
        The default cell list still names them because it is the catalog, so a
        cell-name check keeps working; skip.conf is what keeps them out of the
        sweep.
        """
        catalog = rn.RUNNER_REPO / rn.CATALOG_RS
        if not catalog.is_file():
            self.skipTest("runner copy without the product tree (self-update sandbox)")
        fallible = re.findall(r'Entry::fallible\(\s*"([A-Za-z0-9_]+)"', rn.rtext(catalog))
        self.assertIn("quest_watch_seed", fallible)
        self.assertIn("quest_watch_speed", fallible)

        skips = rn.read_skips(rn.HERE / "skip.conf")
        missing = [name for name in fallible if name not in skips]
        self.assertEqual(
            missing, [], f"input-dependent scenarios would run in the plain sweep: {missing}")
        self.assertIn("QUEST_WATCH_SEED", skips["quest_watch_seed"])
        self.assertIn("QUEST_WATCH_SPEED_MS", skips["quest_watch_speed"])

        listed = rn.catalog_cells(rn.RUNNER_REPO)
        for name in fallible:
            self.assertIn(name, listed, "explicit selection needs the catalog name")


class TemporaryCargoEnvironmentTests(unittest.TestCase):
    def test_builds_with_ephemeral_home_share_runner_cache_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with mock.patch.object(rn, "ROOT", root):
                build = rn.build_env(root / "build")
                lane = rn.lane_env(root / "home", root / "tmp", root / "target", {})
            expected = str(root / "sccache")
            self.assertEqual(build["SCCACHE_DIR"], expected)
            self.assertEqual(lane["SCCACHE_DIR"], expected)


class MacQuietLockTests(unittest.TestCase):
    def test_base_env_passes_nightly_quiet_lock(self):
        lock = "/tmp/MAC-QUIET.lock"
        with mock.patch.dict(rn.os.environ, {"NIGHTLY_QUIET_LOCK": lock}):
            env = rn.base_env()
        self.assertEqual(env["NIGHTLY_QUIET_LOCK"], lock)

    def test_lock_at_cell_boundary_records_unavailable_and_does_not_start_cell(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lock = root / "MAC-QUIET.lock"
            lock.touch()
            run_dir, work = root / "run", root / "work"
            base = rn.CellResult(cell="", result="NOT_RUN", branch="dev", commit="abc123456",
                                 platform="macos-arm64")
            with mock.patch.object(rn, "QUIET_LOCK", lock), \
                    mock.patch.object(rn, "_quiet_lock_reason", None), \
                    mock.patch.object(rn, "log", lambda _message: None):
                result = rn.run_cell("quester_path", "tui", root / "missing-tui", run_dir, work, base,
                                     rn.time.monotonic() + 60)
            self.assertEqual(result.result, "UNAVAILABLE")
            self.assertIn("MAC-QUIET", result.reason)
            self.assertFalse(work.exists())

    @unittest.skipUnless(os.name == "posix", "live process-group test requires POSIX")
    def test_lock_stops_active_tui_and_panel_cells_as_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = rn.CellResult(cell="", result="NOT_RUN", branch="dev", commit="abc123456",
                                 platform="macos-arm64")
            command = [sys.executable, "-c", "import time; time.sleep(30)"]
            for frontend in ("tui", "panel"):
                with self.subTest(frontend=frontend):
                    lock = root / f"{frontend}-MAC-QUIET.lock"
                    run_dir, work = root / f"{frontend}-run", root / f"{frontend}-work"
                    processes = []
                    timers = []
                    original_popen = rn.popen_group

                    def start_cell(cmd, **kwargs):
                        process = original_popen(cmd, **kwargs)
                        processes.append(process)
                        timer = threading.Timer(0.2, lock.touch)
                        timer.start()
                        timers.append(timer)
                        return process

                    patches = [
                        mock.patch.object(rn, "QUIET_LOCK", lock),
                        mock.patch.object(rn, "_quiet_lock_reason", None),
                        mock.patch.object(rn, "IS_WINDOWS", False),
                        mock.patch.object(rn, "ISOHOME", None),
                        mock.patch.object(rn, "popen_group", side_effect=start_cell),
                        mock.patch.object(rn, "tui_cmd", return_value=command),
                        mock.patch.object(rn, "panel_cmd", return_value=command),
                        mock.patch.object(rn, "log", lambda _message: None),
                    ]
                    for patch in patches:
                        patch.start()
                    try:
                        started = rn.time.monotonic()
                        result = rn.run_cell(
                            "quester_path", frontend, root / f"{frontend}-play", run_dir, work, base,
                            rn.time.monotonic() + 60,
                        )
                        elapsed = rn.time.monotonic() - started
                    finally:
                        for patch in reversed(patches):
                            patch.stop()
                    for timer in timers:
                        timer.join(timeout=1)
                    self.assertLess(elapsed, 3)
                    self.assertEqual(result.result, "UNAVAILABLE")
                    self.assertTrue(result.reason.startswith("MAC-QUIET:"))
                    self.assertIsNone(result.first_failure)
                    self.assertIsNone(result.receipt)
                    self.assertEqual(len(processes), 1)
                    self.assertIsNotNone(processes[0].returncode)
                    self.assertNotIn(processes[0].pid, rn._children)

    @unittest.skipUnless(os.name == "posix", "fast-cell quiet-lock test requires POSIX")
    def test_quiet_lock_overrides_a_fast_failure_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = rn.CellResult(cell="", result="NOT_RUN", branch="dev", commit="abc123456",
                                 platform="macos-arm64")
            command = [
                sys.executable, "-c",
                "import json; print(json.dumps({'scenario':'quester_path', "
                "'outcome':'FAIL', 'message':'late failure'}), flush=True)",
            ]
            for frontend in ("tui", "panel"):
                with self.subTest(frontend=frontend):
                    lock = root / f"fast-{frontend}-MAC-QUIET.lock"
                    processes = []
                    exit_watchers = []
                    process_exited = threading.Event()
                    original_popen = rn.popen_group

                    def start_cell(cmd, **kwargs):
                        process = original_popen(cmd, **kwargs)
                        processes.append(process)

                        def notify_exit():
                            process.wait()
                            process_exited.set()

                        watcher = threading.Thread(target=notify_exit, daemon=True)
                        watcher.start()
                        exit_watchers.append(watcher)
                        self.assertTrue(process_exited.wait(timeout=5), "cell did not exit")
                        lock.touch()
                        return process

                    patches = [
                        mock.patch.object(rn, "QUIET_LOCK", lock),
                        mock.patch.object(rn, "_quiet_lock_reason", None),
                        mock.patch.object(rn, "IS_WINDOWS", False),
                        mock.patch.object(rn, "ISOHOME", None),
                        mock.patch.object(rn, "popen_group", side_effect=start_cell),
                        mock.patch.object(rn, "tui_cmd", return_value=command),
                        mock.patch.object(rn, "panel_cmd", return_value=command),
                        mock.patch.object(rn, "log", lambda _message: None),
                    ]
                    for patch in patches:
                        patch.start()
                    try:
                        result = rn.run_cell(
                            "quester_path", frontend, root / f"fast-{frontend}-play",
                            root / f"fast-{frontend}-run", root / f"fast-{frontend}-work", base,
                            rn.time.monotonic() + 60,
                        )
                    finally:
                        for patch in reversed(patches):
                            patch.stop()
                        for watcher in exit_watchers:
                            watcher.join(timeout=1)

                    self.assertEqual(result.result, "UNAVAILABLE")
                    self.assertTrue(result.reason.startswith("MAC-QUIET:"))
                    self.assertIsNone(result.first_failure)
                    self.assertIsNone(result.receipt)
                    self.assertEqual(len(processes), 1)
                    self.assertEqual(processes[0].returncode, 0)
                    self.assertTrue(all(not watcher.is_alive() for watcher in exit_watchers))

    @unittest.skipUnless(os.name == "posix", "process-group permission test requires POSIX")
    def test_stop_cell_process_only_tolerates_eperm_after_leader_exit(self):
        pid = 43210

        def permission_error(number):
            return PermissionError(number, "Operation not permitted")

        def always_eperm(_pid, _signal):
            raise permission_error(errno.EPERM)

        cases = (
            ("term-after-exit", 0, always_eperm, False, 2),
            ("kill-after-exit", 0, [None, permission_error(errno.EPERM)], False, 2),
            ("term-while-live", None, always_eperm, True, 1),
            ("other-permission-error", 0, permission_error(errno.EACCES), True, 1),
        )
        for name, returncode, signal_effect, raises, calls in cases:
            with self.subTest(name=name):
                process = mock.Mock()
                process.poll.return_value = returncode
                process.wait.return_value = returncode
                with mock.patch.object(rn, "_children", {pid: lambda: None}), \
                        mock.patch.object(rn, "IS_WINDOWS", False), \
                        mock.patch.object(rn.os, "killpg", side_effect=signal_effect) as killpg, \
                        mock.patch.object(rn, "log") as log:
                    if raises:
                        with self.assertRaises(PermissionError):
                            rn.stop_cell_process(pid, process)
                    else:
                        rn.stop_cell_process(pid, process)
                self.assertEqual(killpg.call_count, calls)
                if not raises:
                    self.assertTrue(any("EPERM" in call.args[0] for call in log.call_args_list))

    @unittest.skipUnless(os.name == "posix", "untracked process-group test requires POSIX")
    def test_quiet_stop_ignores_an_untracked_process_group(self):
        process = rn.popen_group([sys.executable, "-c", "import time; time.sleep(30)"])
        try:
            self.assertNotIn(process.pid, rn._children)
            rn.stop_cell_process(process.pid, process)
            self.assertIsNone(process.poll())
        finally:
            rn.kill_tree(process.pid, process)
            process.wait()


@unittest.skipUnless(os.name == "posix" and Path("/bin/bash").is_file(),
                     "the Mac nightly launcher requires Bash")
class NightlyMacLauncherTests(unittest.TestCase):
    def test_launcher_runs_guest_controller(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "home"
            config = home / ".config" / "274bot-nightly" / "mac-nightly.env"
            config.parent.mkdir(parents=True)
            runner = root / "runner"
            python = root / "capture-python"
            vm_tool = root / "mac_vm.py"
            capture = root / "arguments.txt"
            vm_tool.write_text("# test helper\n", encoding="utf-8")
            python.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' \"$@\" > \"$MAC_CAPTURE\"\n"
                "printf '%s\\n' \"$NIGHTLY_MAC_VM_TOOL\" \"$NIGHTLY_MAC_BASE\" >> \"$MAC_CAPTURE\"\n",
                encoding="utf-8",
            )
            python.chmod(0o755)
            config.write_text(
                f"NIGHTLY_MAC_RUNNER={runner}\n"
                f"NIGHTLY_MAC_PYTHON={python}\n"
                f"NIGHTLY_MAC_VM_TOOL={vm_tool}\n"
                "NIGHTLY_MAC_BASE=274bot-mac-base\n",
                encoding="utf-8",
            )

            result = subprocess.run(
                ["/bin/bash", str(HERE / "nightly-mac.sh"), "--branch", "dev"],
                capture_output=True,
                check=False,
                env={"HOME": str(home), "MAC_CAPTURE": str(capture), "PATH": "/usr/bin:/bin"},
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            arguments = capture.read_text(encoding="utf-8").splitlines()
            self.assertEqual(
                arguments,
                [
                    "-u",
                    str(runner / "tools/nightly/nightly-mac-guest.py"),
                    "--branch",
                    "dev",
                    str(vm_tool),
                    "274bot-mac-base",
                ],
            )

    def test_launcher_requires_vm_tool_configuration(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "home"
            config = home / ".config" / "274bot-nightly" / "mac-nightly.env"
            config.parent.mkdir(parents=True)
            config.write_text(
                f"NIGHTLY_MAC_RUNNER={root / 'runner'}\n"
                f"NIGHTLY_MAC_PYTHON={root / 'python'}\n",
                encoding="utf-8",
            )

            result = subprocess.run(
                ["/bin/bash", str(HERE / "nightly-mac.sh")],
                capture_output=True,
                check=False,
                env={"HOME": str(home), "PATH": "/usr/bin:/bin"},
                text=True,
            )

            self.assertNotEqual(result.returncode, 0)
            self.assertIn("NIGHTLY_MAC_VM_TOOL", result.stderr)


class SourceManifestTests(unittest.TestCase):
    def test_manifest_covers_run_files_before_done(self):
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            (run_dir / "cells" / "walk").mkdir(parents=True)
            (run_dir / "summary.json").write_text("{\"commit\":\"abc\"}\n", encoding="utf-8")
            (run_dir / "cells" / "walk" / "result.json").write_text("{\"result\":\"PASS\"}\n",
                                                                    encoding="utf-8")

            rn.write_source_manifest(run_dir)
            rows = [line.split("  ", 1) for line in (run_dir / "SHA256SUMS").read_text(
                encoding="utf-8").splitlines()]

            self.assertEqual([path for _digest, path in rows],
                             ["cells/walk/result.json", "summary.json"])
            for digest, relative in rows:
                self.assertEqual(digest, rn.sha256(run_dir / relative))
            self.assertNotIn("SHA256SUMS", [path for _digest, path in rows])
            self.assertNotIn("DONE", [path for _digest, path in rows])


@unittest.skipUnless(os.name == "posix" and Path("/bin/bash").is_file()
                     and shutil.which("shasum"), "the malbec mirror requires Bash and shasum")
class MalbecMirrorTests(unittest.TestCase):
    def run_mirror(self, *, corrupt: bool) -> subprocess.CompletedProcess:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        remote = root / "remote"
        run_name = "2026-10-22-dev-abcdef123"
        run_dir = remote / run_name
        run_dir.mkdir(parents=True)
        payload = run_dir / "summary.md"
        payload.write_text("source summary\n", encoding="utf-8")
        rn.write_source_manifest(run_dir)
        (run_dir / "DONE").write_text("finished\n", encoding="utf-8")

        rsync = root / "rsync"
        rsync.write_text(
            f"#!{sys.executable}\n"
            "import os, shutil, sys\n"
            "from pathlib import Path\n"
            "args = sys.argv[1:]\n"
            "root = Path(os.environ['FAKE_REMOTE_ROOT'])\n"
            "remote_arg = args[-1] if '--list-only' in args else args[-2]\n"
            "relative = remote_arg.split(':/', 1)[1].strip('/')\n"
            "source = root / relative\n"
            "if '--list-only' in args:\n"
            "    entries = root.iterdir() if not relative else source.iterdir()\n"
            "    for entry in entries:\n"
            "        mode = 'drwxr-xr-x' if entry.is_dir() else '-rw-r--r--'\n"
            "        print(f'{mode} 1 bot bot 128 2026-10-22 00:00 {entry.name}')\n"
            "else:\n"
            "    destination = Path(args[-1])\n"
            "    destination.mkdir(parents=True, exist_ok=True)\n"
            "    for entry in source.iterdir():\n"
            "        if entry.is_file():\n"
            "            shutil.copy2(entry, destination / entry.name)\n"
            "    if os.environ.get('RSYNC_CORRUPT') == '1':\n"
            "        (destination / 'summary.md').write_text('corrupted\\n', encoding='utf-8')\n",
            encoding="utf-8",
        )
        rsync.chmod(0o755)

        home = root / "home"
        config = home / ".config" / "274bot-nightly" / "malbec-mirror.env"
        config.parent.mkdir(parents=True)
        destination = root / "mirror"
        config.write_text(
            f"NIGHTLY_MALBEC_HOST=malbec\n"
            f"NIGHTLY_MALBEC_USER=bot\n"
            f"NIGHTLY_MALBEC_KEY={root / 'key'}\n"
            f"NIGHTLY_MALBEC_KNOWN_HOSTS={root / 'known-hosts'}\n"
            f"NIGHTLY_MALBEC_DEST={destination}\n"
            f"NIGHTLY_MALBEC_RSYNC={rsync}\n",
            encoding="utf-8",
        )
        completed = subprocess.run(
            ["/bin/bash", str(HERE / "malbec-mirror-pull.sh")],
            capture_output=True,
            check=False,
            env={
                "HOME": str(home),
                "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                "FAKE_REMOTE_ROOT": str(remote),
                "RSYNC_CORRUPT": "1" if corrupt else "0",
            },
            text=True,
        )
        self.last_destination = destination / run_name
        self.source_manifest = (run_dir / "SHA256SUMS").read_text(encoding="utf-8")
        return completed

    def test_mirror_accepts_bytes_that_match_the_source_manifest(self):
        result = self.run_mirror(corrupt=False)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("mirrored after malbec SHA256SUMS verification", result.stdout)
        self.assertTrue(self.last_destination.is_dir())
        self.assertEqual((self.last_destination / "SHA256SUMS").read_text(encoding="utf-8"),
                         self.source_manifest)
        self.assertEqual((self.last_destination / "summary.md").read_text(encoding="utf-8"),
                         "source summary\n")

    def test_mirror_rejects_bytes_that_differ_from_the_source_manifest(self):
        result = self.run_mirror(corrupt=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("malbec SHA256SUMS verification failed", result.stdout)
        self.assertFalse(self.last_destination.exists())
        self.assertEqual(list(self.last_destination.parent.glob(".incoming-*")), [])


@unittest.skipUnless(os.name == "posix" and Path("/bin/sh").is_file(),
                     "systemd nightly scripts require a POSIX shell")
class SystemdQuestGateTests(unittest.TestCase):
    def test_shared_service_keeps_zinfandel_revision_274_off_the_quest_path(self):
        service = (HERE / "systemd" / "274bot-nightly.service").read_text(encoding="utf-8")
        self.assertIn("ExecStart=/usr/bin/env NIGHTLY_JOB=main", service)
        self.assertIn("ExecStartPost=/bin/sh /srv/nightly/runner/tools/nightly/systemd/run-quest-job.sh",
                      service)
        self.assertNotIn("Environment=NIGHTLY_ENABLE_QUEST=", service)
        for timer_name in ("274bot-nightly.timer", "274bot-nightly-274.timer"):
            timer = (HERE / "systemd" / timer_name).read_text(encoding="utf-8")
            self.assertIn("Unit=274bot-nightly.service", timer)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            capture = root / "quest-calls.txt"
            mock_bin = root / "bin"
            mock_bin.mkdir()
            python = mock_bin / "python3"
            python.write_text(
                "#!/bin/sh\n"
                "printf '%s\\t%s\\t%s\\t%s\\n' \"$NIGHTLY_JOB\" \"$NIGHTLY_REVISION\" "
                "\"$NIGHTLY_GAME_PORT\" \"$1\" >> \"$QUEST_CAPTURE\"\n",
                encoding="utf-8",
            )
            python.chmod(0o755)
            helper = HERE / "systemd" / "run-quest-job.sh"
            common_env = {
                "PATH": f"{mock_bin}:/usr/bin:/bin",
                "QUEST_CAPTURE": str(capture),
            }
            zinfandel = subprocess.run(
                ["/bin/sh", str(helper)],
                env={**common_env, "NIGHTLY_REVISION": "274"},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(zinfandel.returncode, 0, zinfandel.stderr)
            self.assertFalse(capture.exists())

            common_env["NIGHTLY_ENABLE_QUEST"] = "1"
            unified = subprocess.run(["/bin/sh", str(helper)], env=common_env, capture_output=True, text=True)
            self.assertEqual(unified.returncode, 0, unified.stderr)
            self.assertFalse(capture.exists())
            common_env["NIGHTLY_INCLUDE_QUESTS"] = "0"
            malbec = subprocess.run(
                ["/bin/sh", str(helper)],
                env={**common_env, "NIGHTLY_REVISION": "289"},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(malbec.returncode, 0, malbec.stderr)
            rows = [line.split("\t") for line in capture.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(rows[0][:3], ["quest", "289", "44694"])
            self.assertEqual(Path(rows[0][3]).resolve(), (HERE / "run_nightly.py").resolve())

            unsafe_zinfandel = subprocess.run(
                ["/bin/sh", str(helper)],
                env={**common_env, "NIGHTLY_REVISION": "274", "NIGHTLY_ENABLE_QUEST": "1"},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(unsafe_zinfandel.returncode, 1)
            self.assertIn("refusing quest job", unsafe_zinfandel.stderr)
            self.assertEqual(len(capture.read_text(encoding="utf-8").splitlines()), 1)


class LatencySettingsTests(unittest.TestCase):
    def test_parse_latency_bands(self):
        self.assertEqual(rn.parse_latency_bands(""), [])
        self.assertEqual(rn.parse_latency_bands("50,100,150"), [50, 100, 150])
        self.assertEqual(rn.parse_latency_bands(" 50 , 100 "), [50, 100])
        for bad in ("abc", "0", "-5", "1000", "50,50", "50.5"):
            with self.assertRaises(ValueError, msg=bad):
                rn.parse_latency_bands(bad)

    def test_latency_prefix_stays_inside_the_mint_limit(self):
        # play_bootstrap.rs parse_live_name_prefix accepts 1 to 4 characters.
        self.assertEqual(rn.latency_prefix("nt", 50), "nt50")
        self.assertEqual(rn.latency_prefix("nt", 100), "n100")
        self.assertEqual(rn.latency_prefix("nw", 150), "n150")
        self.assertEqual(rn.latency_prefix("nq", 5), "nq5")
        for rtt in (5, 50, 100, 150, 999):
            self.assertLessEqual(len(rn.latency_prefix("nt", rtt)), 4)
        with self.assertRaises(ValueError):
            rn.latency_prefix("", 50)

    def test_classify_latency_covers_each_table_row(self):
        cases = [
            # (zero, band, proxy_unavailable, expected)
            ("PASS", "PASS", False, "pass"),
            ("PASS", "FAIL", False, "latency-defect"),
            ("PASS", "TIMEOUT", False, "latency-defect"),
            ("PASS", "ERROR", False, "latency-defect"),
            ("PASS", "NOT_RUN", False, "not-run"),
            ("PASS", "UNAVAILABLE", False, "unavailable"),
            ("FAIL", "PASS", False, "also-fails-at-0"),
            ("FAIL", "FAIL", False, "also-fails-at-0"),
            ("TIMEOUT", "FAIL", False, "also-fails-at-0"),
            ("ERROR", "FAIL", False, "also-fails-at-0"),
            ("UNAVAILABLE", "FAIL", False, "no-baseline"),
            ("NOT_RUN", "FAIL", False, "no-baseline"),
            ("SKIP", "PASS", False, "no-baseline"),
            (None, "FAIL", False, "no-baseline"),
            ("PASS", "FAIL", True, "proxy-unavailable"),
            ("PASS", "UNAVAILABLE", True, "proxy-unavailable"),
            (None, "UNAVAILABLE", True, "proxy-unavailable"),
        ]
        for zero, band, proxy, expected in cases:
            self.assertEqual(rn.classify_latency(zero, band, proxy_unavailable=proxy), expected,
                             f"zero={zero} band={band} proxy={proxy}")

    def test_cell_row_omits_latency_keys_on_zero_rows_only(self):
        zero = rn.CellResult(cell="walk", result="PASS", branch="dev", commit="c", platform="p")
        self.assertNotIn("latency_band", rn.cell_row(zero))
        band = rn.CellResult(cell="walk", result="PASS", branch="dev", commit="c", platform="p",
                             latency_band="rtt50", latency_rtt_ms=50, latency_class="pass")
        row = rn.cell_row(band)
        self.assertEqual((row["latency_band"], row["latency_rtt_ms"], row["latency_class"]),
                         ("rtt50", 50, "pass"))

    def test_aggregate_proxy_stats_filters_window_and_direct_records(self):
        def record(opened, first_byte, path, p50, samples, login=None):
            summary = {"p50": p50, "p95": p50 + 5, "samples": samples} if p50 is not None else None
            return {"opened_at_epoch": opened, "first_byte": first_byte, "path": path,
                    "bytes_client_to_server": 10, "bytes_server_to_client": 20,
                    "queue_delay_ms_client_to_server": summary,
                    "queue_delay_ms_server_to_client": summary,
                    "login_first_response_ms": login}

        records = [
            record(100.0, 14, "delayed", 25.0, 10, login=55.0),
            record(101.0, 14, "delayed", 27.0, 30, login=65.0),
            record(102.0, 15, "direct", 0.1, 99),
            record(103.0, None, "none", None, 0),
            record(500.0, 14, "delayed", 75.0, 10, login=999.0),
        ]
        out = rn.aggregate_proxy_stats(records, 99.0, 200.0)
        self.assertEqual(out["records"], 4)
        self.assertEqual(out["connections"], {"game_14": 2, "ondemand_15": 1, "other": 0, "none": 1})
        self.assertEqual(out["bytes_client_to_server"], 40)
        # Sample-weighted median of (25 x10, 27 x30): the direct record never counts.
        self.assertEqual(out["client_to_server"], {"p50_ms": 27.0, "p95_ms": 32.0, "samples": 40})
        self.assertEqual(out["login_first_response_ms"], 60.0)
        empty = rn.aggregate_proxy_stats([])
        self.assertIsNone(empty["client_to_server"]["p50_ms"])
        self.assertEqual(empty["records"], 0)

    def test_latency_flags_point_the_game_port_at_the_proxy_in_local_and_remote_modes(self):
        with mock.patch.object(rn, "ENGINE_MODE", "remote"), \
                mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"), \
                mock.patch.object(rn, "GAME_PORT", 44594), \
                mock.patch.object(rn, "HTTP_PORT", 1080):
            self.assertEqual(rn.engine_flags(),
                             ["--host", "127.0.0.1", "--port", "44594",
                              "--asset-host", "127.0.0.1", "--http-port", "1080"])
            self.assertEqual(rn.engine_flags(49999),
                             ["--host", "127.0.0.1", "--port", "49999",
                              "--asset-host", "127.0.0.1", "--http-port", "1080"])
            cmd = rn.tui_cmd(Path("tui-play"), "walk", game_port=49999)
            self.assertIn("49999", cmd)
            self.assertNotIn("44594", cmd)
        with mock.patch.object(rn, "ENGINE_MODE", "local"), \
                mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"), \
                mock.patch.object(rn, "HTTP_PORT", 1080):
            self.assertEqual(rn.engine_flags(), [])
            self.assertEqual(rn.engine_flags(49999),
                             ["--host", "127.0.0.1", "--port", "49999",
                              "--asset-host", "127.0.0.1", "--http-port", "1080"])

    def test_local_mode_latency_writes_no_legacy_servers_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "home"
            home.mkdir()
            with mock.patch.object(rn, "ENGINE_MODE", "local"), \
                    mock.patch.object(rn, "JOB", "main"), \
                    mock.patch.object(rn, "PROFILE", "local-289"), \
                    mock.patch.object(rn, "REVISION", "289"), \
                    mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"), \
                    mock.patch.object(rn, "GAME_PORT", 44594), \
                    mock.patch.object(rn, "HTTP_PORT", 1080):
                rn.cell_env(home, root / "tmp", root / "evidence", "walk", "nt50", game_port=49999)
            self.assertFalse((home / ".274bot" / "servers.json").exists())

    def test_luau_file_scenario_receipt_and_verdict_parse_cleanly(self):
        pass_line = (
            'PASS: file scenario receipt={"format":"luau-file-scenario/v1",'
            '"plan_id":1,"scenario":"walk","case":"courtyard","outcome":"PASS","failure":null}\n'
        )
        res = rn.CellResult(cell="walk", result="ERROR", branch="dev", commit="c", platform="p")
        receipt = rn.apply_cell_outcome(res, "walk", "tui", pass_line, pass_line, "", False, False, 600)
        self.assertIsNotNone(receipt)
        self.assertEqual(res.result, "PASS")

        fail_line = "FAIL: file scenario walk: step 2 timed out\n"
        res_fail = rn.CellResult(cell="walk", result="ERROR", branch="dev", commit="c", platform="p")
        rn.apply_cell_outcome(res_fail, "walk", "tui", fail_line, fail_line, "", False, False, 600)
        self.assertEqual(res_fail.result, "FAIL")
        self.assertIn("step 2 timed out", res_fail.first_failure or "")

    def test_cargo_frontends_builds_a_legacy_tree_play_binary_with_declared_luau(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp)
            (tree / "crates" / "tui").mkdir(parents=True)
            (tree / "crates" / "tui" / "Cargo.toml").write_text(
                '[features]\nscenario-luau = ["frontend-core/scenario-luau"]\n',
                encoding="utf-8",
            )
            seen = []
            with mock.patch.object(rn, "run", side_effect=lambda cmd, **kw: seen.append(cmd)):
                bins = rn.cargo_frontends(tree, {}, tree / "build.log", ["tui", "panel"], 60)
            self.assertEqual(bins, {"tui": "tui-play", "panel": "panel-play"})
            self.assertEqual(
                seen,
                [["cargo", "build", "--locked", "--release", "--features", "tui/scenario-luau",
                  "-p", "tui", "--bin", "tui-play", "-p", "panel", "--bin", "panel-play"]],
            )

    def test_local_mode_without_a_latency_port_writes_no_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "home"
            home.mkdir()
            with mock.patch.object(rn, "ENGINE_MODE", "local"), \
                    mock.patch.object(rn, "JOB", "main"), \
                    mock.patch.object(rn, "PROFILE", "local-289"):
                rn.cell_env(home, root / "tmp", root / "evidence", "walk", "nt")
            self.assertFalse((home / ".274bot" / "servers.json").exists())


class LatencyMatrixTests(unittest.TestCase):
    @staticmethod
    def row(cell, result, *, ticks=None, band=None, rtt=None, cls=None):
        return rn.CellResult(cell=cell, result=result, branch="dev", commit="c", platform="p",
                             ticks=ticks, latency_band=band, latency_rtt_ms=rtt, latency_class=cls)

    def test_matrix_sorts_defects_first_and_shows_tick_delta(self):
        zero = [self.row("walk", "PASS", ticks=10), self.row("cook", "FAIL", ticks=3),
                self.row("alcher", "PASS", ticks=7)]
        latency = [
            self.row("walk", "PASS", ticks=10, band="rtt50", rtt=50, cls="pass"),
            self.row("walk", "FAIL", ticks=12, band="rtt150", rtt=150, cls="latency-defect"),
            self.row("cook", "FAIL", ticks=3, band="rtt50", rtt=50, cls="also-fails-at-0"),
            self.row("cook", "FAIL", ticks=4, band="rtt150", rtt=150, cls="also-fails-at-0"),
            self.row("alcher", "PASS", ticks=7, band="rtt50", rtt=50, cls="pass"),
            self.row("alcher", "PASS", ticks=7, band="rtt150", rtt=150, cls="pass"),
        ]
        md = rn.md_latency_matrix(zero, latency)
        self.assertEqual(md[0], "| Cell | rtt0 | rtt50 | rtt150 | Class | Ticks 0→150 |")
        body = [line for line in md if line.startswith("| `")]
        self.assertEqual([line.split("`")[1] for line in body], ["walk", "cook", "alcher"])
        self.assertIn("latency-defect", body[0])
        self.assertIn("10→12", body[0])
        self.assertIn("also-fails-at-0", body[1])


def _start_echo_server() -> tuple[socket.socket, int, threading.Thread, threading.Event]:
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(64)
    listener.settimeout(0.25)
    stopping = threading.Event()

    def accept() -> None:
        accept_loop(listener, stopping, echo_socket)

    thread = threading.Thread(target=accept, daemon=True)
    thread.start()
    return listener, listener.getsockname()[1], thread, stopping


class LatencyPassTests(unittest.TestCase):
    """The pass against a fake cell runner and a real proxy subprocess."""

    def run_pass(self, root: Path, upstream_port: int, outcomes: dict, *,
                 traffic: bool = True, stats_p50_override: float | None = None,
                 latency_rtts: tuple[int, ...] = (50,), traffic_rounds: int = 1):
        run_dir = root / "run"
        run_dir.mkdir(parents=True)
        binary = root / "tui-play"
        binary.write_bytes(b"fake-frontend")
        base = rn.CellResult(cell="", result="NOT_RUN", branch="dev", commit="c" * 9, platform="test")

        def fake_run_cell(cell, frontend, _binary, cell_run_dir, _work, cell_base, _deadline,
                          game_port=None, name_prefix=None, root_name=None, step=None):
            started = time.monotonic()
            result = rn.CellResult(**{**rn.asdict(cell_base), "cell": cell, "frontend": frontend,
                                      "renderer": "cpu", "started": rn.now_iso()})
            if traffic:
                with socket.create_connection(("127.0.0.1", game_port), timeout=10) as sock:
                    for _ in range(traffic_rounds):
                        sock.sendall(bytes([14]) + b"ping")
                        echoed = b""
                        while len(echoed) < 5:
                            echoed += sock.recv(5 - len(echoed))
            result.result, result.ticks = outcomes[cell]
            result.wall_s = round(time.monotonic() - started, 3)
            cell_dir = cell_run_dir / root_name / cell
            cell_dir.mkdir(parents=True, exist_ok=True)
            return rn.write_cell(cell_dir, result)

        zero = {
            "walk": rn.CellResult(cell="walk", result="PASS", branch="dev", commit="c" * 9,
                                  platform="test", ticks=10),
            "cook": rn.CellResult(cell="cook", result="PASS", branch="dev", commit="c" * 9,
                                  platform="test", ticks=4),
            "bank": rn.CellResult(cell="bank", result="FAIL", branch="dev", commit="c" * 9,
                                  platform="test", ticks=1),
        }
        patches = [
            mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"),
            mock.patch.object(rn, "GAME_PORT", upstream_port),
            mock.patch.object(rn, "ENGINE_MODE", "remote"),
            mock.patch.object(rn, "REQUIRE_CONSOLE", False),
            mock.patch.object(rn, "NAME_PREFIX", "nt"),
            mock.patch.object(rn, "engine_start", lambda _run_dir: (True, "fake engine")),
            mock.patch.object(rn, "engine_stop", lambda _run_dir: None),
            mock.patch.object(rn, "run_cell", fake_run_cell),
            mock.patch.object(rn, "log", lambda _message: None),
        ]
        if stats_p50_override is not None:
            real_read = rn.read_proxy_stats

            def override_p50(path):
                rows = real_read(path)
                for row in rows:
                    for field in ("queue_delay_ms_client_to_server",
                                  "queue_delay_ms_server_to_client"):
                        if row.get(field):
                            row[field] = {**row[field], "p50": stats_p50_override}
                return rows

            patches.append(mock.patch.object(rn, "read_proxy_stats", override_p50))
        for patch in patches:
            patch.start()
        try:
            rows, meta = rn.run_latency_pass("dev", binary, list(outcomes), list(latency_rtts), run_dir,
                                             root / "work", base, {}, 2, zero, None, True)
        finally:
            for patch in patches:
                patch.stop()
        return rows, meta, run_dir

    def test_fake_engine_run_writes_sidecars_classes_and_rows(self):
        listener, echo_port, thread, stopping = _start_echo_server()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                # Fixed p50 inputs keep classification and sidecar assertions independent of host load.
                rows, meta, run_dir = self.run_pass(
                    Path(tmp), echo_port,
                    {"walk": ("PASS", 10), "cook": ("FAIL", 4), "bank": ("FAIL", 1)},
                    latency_rtts=(395,), traffic_rounds=5, stats_p50_override=197.5)
                by_cell = {row.cell: row for row in rows}
                self.assertEqual(by_cell["walk"].latency_class, "pass", by_cell["walk"].reason)
                self.assertEqual(by_cell["cook"].latency_class, "latency-defect")
                self.assertEqual(by_cell["bank"].latency_class, "also-fails-at-0",
                                 by_cell["bank"].reason)
                for row in rows:
                    cell_dir = run_dir / "cells-latency" / "rtt395" / row.cell
                    doc = json.loads((cell_dir / "latency.json").read_text(encoding="utf-8"))
                    self.assertEqual(doc["band"], "rtt395")
                    self.assertEqual(doc["configured_rtt_ms"], 395)
                    self.assertEqual(doc["configured_one_way_ms"], 197.5)
                    self.assertEqual(doc["account_prefix"], "n395")
                    self.assertEqual(doc["latency_class"], row.latency_class)
                    self.assertIsNotNone(doc["frontend_sha256"])
                    p50 = doc["measured"]["client_to_server"]["p50_ms"]
                    self.assertLessEqual(abs(p50 - 197.5), 10.0)
                    self.assertIsNotNone(doc["login_first_response_ms"])
                    saved = json.loads((cell_dir / "result.json").read_text(encoding="utf-8"))
                    self.assertEqual(saved["latency_band"], "rtt395")
                    self.assertEqual(saved["latency_rtt_ms"], 395)
                    self.assertEqual(saved["latency_class"], row.latency_class)
                stats = run_dir / "latency" / "rtt395" / "proxy-stats.jsonl"
                records = rn.read_proxy_stats(stats)
                self.assertGreaterEqual(len(records), 3)
                self.assertGreaterEqual(sum(record["queue_delay_ms_client_to_server"]["samples"]
                                            for record in records), 15)
                self.assertGreaterEqual(sum(record["queue_delay_ms_server_to_client"]["samples"]
                                            for record in records), 15)
                self.assertEqual(meta["bands"][0]["band"], "rtt395")
                self.assertTrue(meta["report_only"])
        finally:
            stopping.set()
            listener.close()
            thread.join(timeout=5)

    def test_dead_upstream_yields_proxy_unavailable_rows_and_no_cells_start(self):
        dead = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        dead.bind(("127.0.0.1", 0))
        dead_port = dead.getsockname()[1]
        dead.close()
        with tempfile.TemporaryDirectory() as tmp:
            rows, _meta, run_dir = self.run_pass(
                Path(tmp), dead_port, {"walk": ("PASS", 1)}, traffic=False)
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0].result, "UNAVAILABLE")
            self.assertEqual(rows[0].latency_class, "proxy-unavailable")
            self.assertIn("latency proxy unavailable", rows[0].reason or "")
            doc = json.loads((run_dir / "cells-latency" / "rtt50" / "walk" / "latency.json")
                             .read_text(encoding="utf-8"))
            self.assertEqual(doc["measured"]["records"], 0)

    def test_a_pass_without_delayed_traffic_fails_the_health_rule(self):
        listener, echo_port, thread, stopping = _start_echo_server()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                rows, _meta, _run_dir = self.run_pass(
                    Path(tmp), echo_port, {"walk": ("PASS", 1)}, traffic=False)
                self.assertEqual(rows[0].result, "UNAVAILABLE")
                self.assertEqual(rows[0].latency_class, "proxy-unavailable")
                self.assertIn("no delayed connection", rows[0].reason or "")
        finally:
            stopping.set()
            listener.close()
            thread.join(timeout=5)

    def test_an_off_band_measured_delay_fails_the_health_rule(self):
        listener, echo_port, thread, stopping = _start_echo_server()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                # Real traffic through the real proxy, with every measured
                # p50 rewritten to 90 ms against a 25 ms one-way band.
                rows, _meta, _run_dir = self.run_pass(
                    Path(tmp), echo_port, {"walk": ("PASS", 1)}, stats_p50_override=90.0)
                self.assertEqual(rows[0].result, "UNAVAILABLE")
                self.assertEqual(rows[0].latency_class, "proxy-unavailable")
                self.assertIn("measured queue delay p50", rows[0].reason or "")
        finally:
            stopping.set()
            listener.close()
            thread.join(timeout=5)


class LatencyRunBranchTests(unittest.TestCase):
    def run_unavailable_branch(self, *, latency_bands, latency_cells):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)

        fake_update_tree = _fake_update_tree(["walk", "cook_bot", "quester_path"], "b" * 40)

        patches = [
            mock.patch.object(rn, "ROOT", root),
            mock.patch.object(rn, "CATALOG", root / "rs2b0t"),
            mock.patch.object(rn, "FRESH_TREES", False),
            mock.patch.object(rn, "update_tree", fake_update_tree),
            mock.patch.object(rn, "log", lambda _message: None),
        ]
        for patch in patches:
            patch.start()
        try:
            run_dir = rn.run_branch("dev", 1, None, None, unavailable="test night off",
                                    latency_bands=latency_bands, latency_cells=latency_cells)
        finally:
            for patch in patches:
                patch.stop()
        return run_dir, json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))

    def test_lane_off_adds_no_latency_keys_anywhere(self):
        run_dir, summary = self.run_unavailable_branch(latency_bands=[], latency_cells=["walk"])
        self.assertNotIn("latency", summary)
        self.assertNotIn("latency_counts", summary)
        self.assertNotIn("latency_cells", summary)
        for row in summary["cells"]:
            self.assertNotIn("latency_band", row)
        self.assertNotIn("Latency lane", (run_dir / "summary.md").read_text(encoding="utf-8"))
        self.assertFalse((run_dir / "cells-latency").exists())
        self.assertTrue((run_dir / "DONE").is_file())

    def test_lane_on_an_unavailable_night_writes_matrix_and_sidecars(self):
        run_dir, summary = self.run_unavailable_branch(latency_bands=[50], latency_cells=["walk"])
        self.assertEqual(len(summary["latency_cells"]), 1)
        row = summary["latency_cells"][0]
        self.assertEqual((row["cell"], row["result"], row["latency_band"], row["latency_class"]),
                         ("walk", "UNAVAILABLE", "rtt50", "no-baseline"))
        self.assertEqual(summary["latency_counts"]["no-baseline"], 1)
        # The main counts still describe the zero run only.
        self.assertEqual(sum(summary["counts"].values()), len(summary["cells"]))
        self.assertTrue(summary["latency"]["report_only"])
        md = (run_dir / "summary.md").read_text(encoding="utf-8")
        self.assertIn("## Latency lane (tui, dev only, report-only)", md)
        self.assertIn("| `walk` | UNAVAILABLE | UNAVAILABLE | no-baseline |", md)
        doc = json.loads((run_dir / "cells-latency" / "rtt50" / "walk" / "latency.json")
                         .read_text(encoding="utf-8"))
        self.assertEqual(doc["configured_one_way_ms"], 25.0)
        self.assertIsNone(doc["proxy"]["listen_port"])
        self.assertTrue((run_dir / "DONE").is_file())

    def test_a_latency_name_outside_the_catalog_fails_the_run(self):
        _run_dir, summary = self.run_unavailable_branch(latency_bands=[50], latency_cells=["nope"])
        self.assertIn("latency cell list: names not in the catalog: nope", summary["build"]["error"])

    def test_a_quest_cell_in_the_latency_list_fails_the_run(self):
        _run_dir, summary = self.run_unavailable_branch(
            latency_bands=[50], latency_cells=["quester_path"])
        self.assertIn("quest cells stay out of the latency lane: quester_path",
                      summary["build"]["error"])


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class Rs2b0tApiDriftTests(unittest.TestCase):
    """The rs2b0t API drift check: freeze from the tree, diff from the catalog.

    A temporary git repository stands in for upstream rs2b0t, so no test
    touches the network. The catalog checkout plays the object store: the
    check fetches upstream `main` into `refs/nightly/upstream-main` and
    never moves the catalog's checked-out commit.
    """

    def setUp(self):
        rn._api_upstream.clear()
        self.addCleanup(rn._api_upstream.clear)

    @staticmethod
    def write_api(repo: Path, marker: str) -> None:
        package = repo / "packages" / "rs2b0t-api"
        package.mkdir(parents=True, exist_ok=True)
        (package / "index.d.ts").write_text(
            f"export declare const marker: string; // {marker}\n", encoding="utf-8")
        (package / "index.js").write_text(
            f"module.exports = {{ marker: '{marker}' }};\n", encoding="utf-8")

    def commit_api(self, repo: Path, message: str, marker: str) -> str:
        self.write_api(repo, marker)
        git("add", ".", cwd=repo)
        git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
            "commit", "-qm", message, cwd=repo)
        return git("rev-parse", "HEAD", cwd=repo)

    def make_repo(self, root: Path, name: str, *, branch: str = "main") -> Path:
        repo = root / name
        repo.mkdir()
        git("init", "-q", cwd=repo)
        git("symbolic-ref", "HEAD", f"refs/heads/{branch}", cwd=repo)
        return repo

    def make_tree(self, root: Path, repository: str, revision: str) -> Path:
        tree = root / "tree"
        contract = tree / "crates" / "script-js" / "compat-js"
        contract.mkdir(parents=True)
        (contract / "abi-contract.json").write_text(json.dumps({
            "frozen_source": {
                "repository": repository,
                "revision": revision,
                "runtime_declarations": "packages/rs2b0t-api/index.js",
                "typed_declarations": "packages/rs2b0t-api/index.d.ts",
            },
        }), encoding="utf-8")
        return tree

    def test_unchanged_names_both_shorts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = self.make_tree(root, str(upstream), frozen)

            info = rn.check_rs2b0t_api_drift(tree, catalog)

            self.assertEqual(info["status"], "unchanged")
            self.assertEqual(info["freeze_revision"], frozen)
            self.assertEqual(info["upstream_revision"], frozen)
            self.assertEqual(info["files"], {})
            self.assertEqual(info["commit_count"], 0)
            self.assertEqual(rn.api_drift_md_line(info),
                             f"rs2b0t API: unchanged since {frozen[:8]} (upstream main {frozen[:8]})")

    def test_changed_reports_file_stats_and_commits(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            tip = self.commit_api(upstream, "api v2", "v2")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = self.make_tree(root, str(upstream), frozen)

            info = rn.check_rs2b0t_api_drift(tree, catalog)

            self.assertEqual(info["status"], "changed")
            self.assertEqual(info["freeze_revision"], frozen)
            self.assertEqual(info["upstream_revision"], tip)
            self.assertEqual(info["files"], {
                "packages/rs2b0t-api/index.d.ts": {"added": 1, "deleted": 1},
                "packages/rs2b0t-api/index.js": {"added": 1, "deleted": 1},
            })
            self.assertEqual(info["commits"], [{"sha": tip[:8], "subject": "api v2"}])
            self.assertEqual(info["commit_count"], 1)
            line = rn.api_drift_md_line(info)
            self.assertIn(f"rs2b0t API: CHANGED since freeze {frozen[:8]} (upstream main {tip[:8]})", line)
            self.assertIn("index.d.ts +1 -1", line)
            self.assertIn("index.js +1 -1", line)
            self.assertIn(f"commits: {tip[:8]} api v2", line)

    def test_commit_list_caps_at_ten(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            tip = frozen
            for seq in range(12):
                tip = self.commit_api(upstream, f"api change {seq}", f"v{seq}")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = self.make_tree(root, str(upstream), frozen)

            info = rn.check_rs2b0t_api_drift(tree, catalog)

            self.assertEqual(info["status"], "changed")
            self.assertEqual(info["commit_count"], 12)
            self.assertEqual(len(info["commits"]), 10)
            line = rn.api_drift_md_line(info)
            self.assertIn("(+2 more)", line)
            self.assertNotIn("api change 0", line)

    def test_fetch_failure_is_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = self.make_tree(root, str(root / "no-such-upstream"), "0" * 40)

            info = rn.check_rs2b0t_api_drift(tree, catalog)

            self.assertEqual(info["status"], "unavailable")
            self.assertIsNone(info["upstream_revision"])
            self.assertTrue(info["reason"])
            line = rn.api_drift_md_line(info)
            self.assertTrue(line.startswith("rs2b0t API: UNAVAILABLE ("))
            self.assertNotIn("unchanged", line)

    def test_catalog_checkout_is_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            tip = self.commit_api(upstream, "api v2", "v2")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            head_before = git("rev-parse", "HEAD", cwd=catalog)
            tree = self.make_tree(root, str(upstream), frozen)

            info = rn.check_rs2b0t_api_drift(tree, catalog)

            self.assertEqual(info["status"], "changed")
            self.assertEqual(git("rev-parse", "HEAD", cwd=catalog), head_before)
            self.assertEqual(
                git("rev-parse", rn.RS2B0T_UPSTREAM_REF, cwd=catalog), tip)

    def test_freeze_revision_comes_from_the_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            old = self.commit_api(upstream, "api v1", "v1")
            tip = self.commit_api(upstream, "api v2", "v2")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")

            old_info = rn.check_rs2b0t_api_drift(self.make_tree(root, str(upstream), old), catalog)
            rn._api_upstream.clear()
            new_tree = root / "tree"
            contract = new_tree / "crates" / "script-js" / "compat-js" / "abi-contract.json"
            contract.write_text(json.dumps({"frozen_source": {"repository": str(upstream),
                                                              "revision": tip}}), encoding="utf-8")
            new_info = rn.check_rs2b0t_api_drift(new_tree, catalog)

            self.assertEqual(old_info["freeze_revision"], old)
            self.assertEqual(old_info["status"], "changed")
            self.assertEqual(new_info["freeze_revision"], tip)
            self.assertEqual(new_info["status"], "unchanged")

    def test_missing_contract_checks_nothing_and_reports_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            self.commit_api(upstream, "api v1", "v1")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = root / "tree"
            tree.mkdir()

            info = rn.check_rs2b0t_api_drift(tree, catalog)

            self.assertEqual(info["status"], "unavailable")
            self.assertIn("abi-contract", info["reason"])
            fetched = subprocess.run(
                ["git", "rev-parse", rn.RS2B0T_UPSTREAM_REF], cwd=catalog,
                capture_output=True, text=True)
            self.assertNotEqual(fetched.returncode, 0)

    def test_missing_tree_is_unavailable_never_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")

            info = rn.check_rs2b0t_api_drift(None, catalog)

            self.assertEqual(info["status"], "unavailable")
            self.assertNotEqual(info["status"], "unchanged")

    def test_non_git_staged_catalog_uses_bare_state_mirror(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            staged_catalog = root / "staged-catalog"
            staged_catalog.mkdir()
            tree = self.make_tree(root, str(upstream), frozen)
            with mock.patch.object(rn, "ROOT", root / "nightly-root"):
                info = rn.check_rs2b0t_api_drift(tree, staged_catalog)
            self.assertEqual(info["status"], "unchanged")
            self.assertTrue((root / "nightly-root" / "state" / "rs2b0t-api-drift.git" / "HEAD").is_file())

    def test_unusable_bare_mirror_reports_its_init_failure_not_the_catalog(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            staged_catalog = root / "staged-catalog"
            staged_catalog.mkdir()
            tree = self.make_tree(root, str(upstream), frozen)
            state = root / "nightly-root" / "state"
            state.mkdir(parents=True)
            (state / "rs2b0t-api-drift.git").write_text("a file, not a bare mirror\n", encoding="utf-8")
            with mock.patch.object(rn, "ROOT", root / "nightly-root"):
                info = rn.check_rs2b0t_api_drift(tree, staged_catalog)
            self.assertEqual(info["status"], "unavailable")
            self.assertIn("bare drift mirror init failed", info["reason"])
            self.assertNotIn("not a git repository", info["reason"])

    def test_quiet_lock_before_fetch_is_unavailable_and_starts_no_fetch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = self.make_tree(root, str(upstream), frozen)
            lock = root / "MAC-QUIET.lock"
            lock.write_text("quiet\n", encoding="utf-8")
            old_lock = rn.QUIET_LOCK
            old_reason = rn._quiet_lock_reason
            rn.QUIET_LOCK = lock
            rn._quiet_lock_reason = None
            try:
                with mock.patch.object(rn, "log", lambda _message: None):
                    info = rn.check_rs2b0t_api_drift(tree, catalog)
            finally:
                rn.QUIET_LOCK = old_lock
                rn._quiet_lock_reason = old_reason
            self.assertEqual(info["status"], "unavailable")
            self.assertIn("quiet lock held", info.get("reason") or "")
            self.assertNotIn("unchanged", rn.api_drift_md_line(info))
            fetched = subprocess.run(
                ["git", "rev-parse", rn.RS2B0T_UPSTREAM_REF], cwd=catalog,
                capture_output=True, text=True)
            self.assertNotEqual(fetched.returncode, 0)

    @unittest.skipIf(os.name == "nt", "the fake git uses a POSIX shell and sleep")
    def test_fetch_timeout_kills_the_process_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            self.commit_api(upstream, "api v1", "v1")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            real_git = shutil.which("git")
            self.assertTrue(real_git)
            pid_file = root / "grandchild.pid"
            if pid_file.exists():
                pid_file.unlink()
            fake_bin = root / "fakebin"
            fake_bin.mkdir()
            fake_git = fake_bin / "git"
            fake_git.write_text(
                "#!/bin/sh\n"
                'for a in "$@"; do if [ "$a" = "fetch" ]; then\n'
                f'  sleep 60 &\n  echo $! > "{pid_file}"\n  wait\n  exit 0\nfi; done\n'
                f'exec "{real_git}" "$@"\n',
                encoding="utf-8")
            fake_git.chmod(0o755)
            old_path = os.environ.get("PATH", "")
            os.environ["PATH"] = f"{fake_bin}{os.pathsep}{old_path}"
            try:
                with self.assertRaises(RuntimeError) as ctx:
                    rn.fetch_upstream_main(catalog, str(upstream), timeout=2)
            finally:
                os.environ["PATH"] = old_path
            self.assertIn("timed out", str(ctx.exception))
            grandchild = int(pid_file.read_text(encoding="utf-8").strip())
            time.sleep(0.5)
            try:
                with self.assertRaises(OSError):
                    os.kill(grandchild, 0)
            finally:
                try:
                    os.kill(grandchild, 9)
                except OSError:
                    pass

    def test_git_log_failure_is_unavailable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            upstream = self.make_repo(root, "upstream")
            frozen = self.commit_api(upstream, "api v1", "v1")
            self.commit_api(upstream, "api v2", "v2")
            catalog = self.make_repo(root, "catalog")
            self.commit_api(catalog, "catalog seed", "seed")
            tree = self.make_tree(root, str(upstream), frozen)
            real_git = shutil.which("git")
            self.assertTrue(real_git)
            # A Python fake routed through `git_cmd`, not a PATH shell
            # script: Windows never runs an extensionless `git` file
            # (process creation appends .exe only), so the old shell fake
            # never intercepted there and the real `log` succeeded. The
            # fake still fails a real subprocess with the real exit code
            # and stderr, and delegates every other git call to real git.
            fake_py = root / "fake_git.py"
            fake_py.write_text(
                "import subprocess, sys\n"
                "real, args = sys.argv[1], sys.argv[2:]\n"
                "if 'log' in args:\n"
                "    sys.stderr.write('fake log failure: boom\\n')\n"
                "    sys.exit(9)\n"
                "sys.exit(subprocess.run([real, *args]).returncode)\n",
                encoding="utf-8")

            def fake_git_cmd(*args: str) -> list[str]:
                return [sys.executable, str(fake_py), real_git, *args]

            with mock.patch.object(rn, "git_cmd", side_effect=fake_git_cmd):
                info = rn.check_rs2b0t_api_drift(tree, catalog)
            self.assertEqual(info["status"], "unavailable")
            self.assertIn("9", info.get("reason") or "")
            self.assertIn("boom", info.get("reason") or "")
            line = rn.api_drift_md_line(info)
            self.assertTrue(line.startswith("rs2b0t API: UNAVAILABLE ("))
            self.assertNotIn("CHANGED", line)

    def test_run_branch_summary_carries_the_drift_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            fake_update_tree = _fake_update_tree(["walk"], "b" * 40)

            patches = [
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "CATALOG", root / "rs2b0t"),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "update_tree", fake_update_tree),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                run_dir = rn.run_branch("dev", 1, None, None, unavailable="test night off")
            finally:
                for patch in reversed(patches):
                    patch.stop()
            summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
            # The fake tree has no abi-contract.json, so no fetch runs.
            self.assertEqual(summary["rs2b0t_api"]["status"], "unavailable")
            md = (run_dir / "summary.md").read_text(encoding="utf-8")
            self.assertIn("- rs2b0t API: UNAVAILABLE (", md)


def make_branch_repo(root: Path, name: str, *, branch: str = "dev",
                     files: dict | None = None) -> Path:
    """A git repo with `files` committed on `branch` (branch-list test helper)."""
    return shared_make_branch_repo(git, root, name, branch=branch, files=files,
                                   user="test", email="test@example.invalid")


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class BranchListTests(unittest.TestCase):
    def test_github_list_is_used_when_the_fetch_works(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            origin = make_branch_repo(root, "origin", branch="dev", files={
                "tools/nightly/branches.conf": "scratch-fix\ndev\n"})
            tip = git("rev-parse", "HEAD", cwd=origin)
            runner = root / "runner"
            subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
            local = root / "branches.conf"
            local.write_text("stale-branch\n", encoding="utf-8")
            with mock.patch.dict(os.environ):
                os.environ.pop("NIGHTLY_BRANCHES", None)
                branches, info = rn.resolve_branch_list(None, runner, local)
            self.assertEqual(branches, ["scratch-fix", "dev"])
            self.assertEqual(info["source"], "github")
            self.assertEqual(info["commit"], tip)

    def test_local_list_and_a_summary_note_when_the_fetch_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # No origin remote: the fetch must fail.
            runner = make_branch_repo(root, "runner", branch="dev")
            local = root / "branches.conf"
            local.write_text("# local list\nfix-line\ndev\n", encoding="utf-8")
            with mock.patch.dict(os.environ):
                os.environ.pop("NIGHTLY_BRANCHES", None)
                branches, info = rn.resolve_branch_list(None, runner, local)
            self.assertEqual(branches, ["fix-line", "dev"])
            self.assertEqual(info["source"], "local")
            self.assertIn("fetch", info["note"])

    def test_explicit_branch_wins_without_a_fetch(self):
        with tempfile.TemporaryDirectory() as tmp:
            runner = make_branch_repo(Path(tmp), "runner", branch="dev")
            with mock.patch.dict(os.environ):
                os.environ.pop("NIGHTLY_BRANCHES", None)
                with mock.patch.object(rn, "read_remote_branches",
                                       side_effect=AssertionError("must not fetch")):
                    branches, info = rn.resolve_branch_list(["dev"], runner)
            self.assertEqual(branches, ["dev"])
            self.assertEqual(info["source"], "cli")

    def test_env_branches_win_without_a_fetch(self):
        with tempfile.TemporaryDirectory() as tmp:
            runner = make_branch_repo(Path(tmp), "runner", branch="dev")
            with mock.patch.dict(os.environ, {"NIGHTLY_BRANCHES": "release/0.2.6 dev"}):
                with mock.patch.object(rn, "read_remote_branches",
                                       side_effect=AssertionError("must not fetch")):
                    branches, info = rn.resolve_branch_list(None, runner)
            self.assertEqual(branches, ["release/0.2.6", "dev"])
            self.assertEqual(info["source"], "env")


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class SelfUpdateTests(unittest.TestCase):
    def setUp(self):
        if os.environ.get("NIGHTLY_SELF_CHECK_ACTIVE"):
            self.skipTest("the self-check does not re-test the updater")

    def enable_update_env(self):
        """Opt into the update path: NIGHTLY_SELF_UPDATE=1, no re-exec state."""
        enable_update_env(self)

    def test_update_is_off_unless_opted_in(self):
        off_values = [None, "0", "", "false", "no", "off"]
        for off in off_values:
            with self.subTest(opt_in=off):
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    origin = make_branch_repo(root, "origin", branch="dev", files={
                        "tools/nightly/run_nightly.py": "# new\n"})
                    runner = root / "runner"
                    subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
                    script = runner / "tools/nightly/run_nightly.py"
                    before = script.read_text(encoding="utf-8")
                    # A broken remote proves no fetch is attempted while off.
                    subprocess.run(["git", "remote", "set-url", "origin", str(root / "missing.git")],
                                   cwd=runner, check=True)
                    calls: list = []
                    with mock.patch.dict(os.environ):
                        os.environ.pop("NIGHTLY_SELF_UPDATE_DONE", None)
                        os.environ.pop("NIGHTLY_SELF_UPDATE_FROM", None)
                        if off is None:
                            os.environ.pop("NIGHTLY_SELF_UPDATE", None)
                        else:
                            os.environ["NIGHTLY_SELF_UPDATE"] = off
                        info = rn.maybe_self_update(runner, script, ["--branch", "dev"],
                                                    _exec=lambda *args: calls.append(args))
                    self.assertEqual(info["status"], "disabled")
                    self.assertEqual(script.read_text(encoding="utf-8"), before)
                    self.assertEqual(calls, [])

    def test_a_failed_self_check_keeps_the_old_code(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            origin = make_branch_repo(root, "origin", branch="dev", files={
                "tools/nightly/run_nightly.py": "# old runner\n"})
            runner = root / "runner"
            subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
            old_head = git("rev-parse", "HEAD", cwd=runner)
            (origin / "tools/nightly/run_nightly.py").write_text("def broken(:\n", encoding="utf-8")
            git("add", ".", cwd=origin)
            git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "broken", cwd=origin)
            tip = git("rev-parse", "HEAD", cwd=origin)
            self.assertNotEqual(tip, old_head)
            script = runner / "tools/nightly/run_nightly.py"
            calls: list = []
            self.enable_update_env()
            info = rn.maybe_self_update(runner, script, ["--branch", "dev"],
                                        _exec=lambda *args: calls.append(args))
            self.assertEqual(info["status"], "check-failed")
            self.assertEqual(info["to"], tip)
            self.assertEqual(script.read_text(encoding="utf-8"), "# old runner\n")
            self.assertEqual(git("rev-parse", "HEAD", cwd=runner), old_head)
            self.assertEqual(calls, [])

    def test_a_passing_self_check_updates_and_reexecs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staged = root / "staged"
            shutil.copytree(HERE, staged / "tools/nightly",
                            ignore=shutil.ignore_patterns("__pycache__"))
            origin = root / "origin"
            origin.mkdir()
            git("init", "-q", cwd=origin)
            git("symbolic-ref", "HEAD", "refs/heads/dev", cwd=origin)
            shutil.copytree(staged / "tools", origin / "tools")
            git("add", ".", cwd=origin)
            git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "runner", cwd=origin)
            runner = root / "runner"
            subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
            probe = "# nightly self-update probe\n"
            with (origin / "tools/nightly/run_nightly.py").open("a", encoding="utf-8") as handle:
                handle.write(probe)
            git("add", ".", cwd=origin)
            git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
                "commit", "-qm", "probe", cwd=origin)
            tip = git("rev-parse", "HEAD", cwd=origin)
            script = runner / "tools/nightly/run_nightly.py"
            calls: list = []
            self.enable_update_env()
            info = rn.maybe_self_update(runner, script, ["--branch", "dev"],
                                        _exec=lambda *args: calls.append(args))
            self.assertIsNone(info)
            self.assertEqual(len(calls), 1)
            executable, argv, _env = calls[0]
            self.assertEqual(executable, sys.executable)
            self.assertEqual(argv[:2], [sys.executable, str(script)])
            self.assertEqual(argv[2:], ["--branch", "dev"])
            self.assertIn(probe, script.read_text(encoding="utf-8"))
            self.assertEqual(git("rev-parse", "HEAD", cwd=runner), tip)

    def test_self_check_timeout_kills_the_process_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            candidate = root / "candidate"
            nightly = candidate / "tools" / "nightly"
            nightly.mkdir(parents=True)
            for name in ("run_nightly.py", "nightly-mac-guest.py", "latency_proxy.py"):
                (nightly / name).write_text("x = 1\n", encoding="utf-8")
            pid_file = root / "grandchild.pid"
            hang = nightly / "test_hang_grandchild.py"
            hang.write_text(
                "import os, subprocess, sys, time\n"
                "pid_file = os.environ.get('HANG_PID_FILE', '')\n"
                "grandchild = subprocess.Popen(\n"
                "    [sys.executable, '-c', 'import time; time.sleep(60)'],\n"
                ")\n"
                "if pid_file:\n"
                "    open(pid_file, 'w').write(str(grandchild.pid))\n"
                "time.sleep(60)\n",
                encoding="utf-8",
            )
            env_patch = mock.patch.dict(os.environ, {"HANG_PID_FILE": str(pid_file)})
            env_patch.start()
            self.addCleanup(env_patch.stop)
            started = time.monotonic()
            ok, detail = rn.self_check_candidate(
                candidate, test_file="test_hang_grandchild.py", timeout=2
            )
            elapsed = time.monotonic() - started
            self.assertFalse(ok)
            self.assertIn("did not finish within", detail)
            self.assertLess(
                elapsed, 30,
                f"the post-kill wait must stay bounded on every host: {elapsed:.1f}s",
            )
            self.assertTrue(pid_file.is_file(), "the hanging test must record its grandchild")
            grandchild = int(pid_file.read_text(encoding="utf-8").strip())
            time.sleep(0.5)
            try:
                with self.assertRaises(OSError):
                    os.kill(grandchild, 0)
            finally:
                try:
                    if os.name == "nt":
                        subprocess.run(
                            ["taskkill", "/F", "/PID", str(grandchild)],
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                            check=False,
                        )
                    else:
                        os.kill(grandchild, 9)
                except OSError:
                    pass

    def make_candidate(self, root: Path, test_name: str, test_text: str) -> Path:
        candidate = root / "candidate"
        nightly = candidate / "tools" / "nightly"
        nightly.mkdir(parents=True)
        for name in ("run_nightly.py", "nightly-mac-guest.py", "latency_proxy.py"):
            (nightly / name).write_text("x = 1\n", encoding="utf-8")
        (nightly / test_name).write_text(test_text, encoding="utf-8")
        return candidate

    def test_the_self_check_does_not_inherit_the_service_environment(self):
        with tempfile.TemporaryDirectory() as tmp:
            candidate = self.make_candidate(
                Path(tmp), "test_probe_env.py",
                "import os, sys\n"
                "leaked = [key for key in ('NIGHTLY_LATENCY_BANDS', 'NIGHTLY_CELLS_FILE',\n"
                "                           'NIGHTLY_REVISION') if os.environ.get(key)]\n"
                "if os.environ.get('NIGHTLY_SELF_CHECK_ACTIVE') != '1':\n"
                "    sys.exit(2)\n"
                "sys.exit(1 if leaked else 0)\n")
            env_patch = mock.patch.dict(os.environ, {
                "NIGHTLY_LATENCY_BANDS": "50,100,150",
                "NIGHTLY_CELLS_FILE": "cells-274.conf",
                "NIGHTLY_REVISION": "274",
            })
            env_patch.start()
            self.addCleanup(env_patch.stop)
            ok, detail = rn.self_check_candidate(
                candidate, test_file="test_probe_env.py", timeout=30)
            self.assertTrue(ok, detail)

    def test_a_failed_self_check_names_the_failing_test(self):
        with tempfile.TemporaryDirectory() as tmp:
            candidate = self.make_candidate(
                Path(tmp), "test_probe_failure.py",
                "import unittest\n\n\n"
                "class ProbeTests(unittest.TestCase):\n"
                "    def test_probe_failure_is_named(self):\n"
                "        self.fail('probe')\n\n\n"
                "if __name__ == '__main__':\n"
                "    unittest.main()\n")
            ok, detail = rn.self_check_candidate(
                candidate, test_file="test_probe_failure.py", timeout=30)
            self.assertFalse(ok)
            self.assertIn("test_probe_failure_is_named", detail)


class ReexecTests(unittest.TestCase):
    def test_windows_reexec_waits_for_the_child_exit_code(self):
        seen: list = []

        def fake_run(args, env):
            seen.append((list(args), dict(env)))
            return subprocess.CompletedProcess(args, 42)

        with mock.patch.object(os, "name", "nt"):
            with mock.patch.object(subprocess, "run", side_effect=fake_run):
                with self.assertRaises(SystemExit) as exited:
                    rn.reexec(sys.executable, [sys.executable, "run_nightly.py"], {"K": "V"})
        self.assertEqual(exited.exception.code, 42)
        self.assertEqual(seen, [([sys.executable, "run_nightly.py"], {"K": "V"})])

    def test_posix_reexec_replaces_the_process(self):
        with mock.patch.object(os, "name", "posix"):
            with mock.patch.object(os, "execvpe", create=True) as execvpe:
                with mock.patch.object(subprocess, "run",
                                       side_effect=AssertionError("must not spawn")):
                    rn.reexec(sys.executable, [sys.executable, "run_nightly.py"], {"K": "V"})
        execvpe.assert_called_once_with(sys.executable, [sys.executable, "run_nightly.py"],
                                        {"K": "V"})


class BranchListSummaryTests(unittest.TestCase):
    def test_run_branch_summary_records_branch_list_and_self_update(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            fake_update_tree = _fake_update_tree(["walk"], "c" * 40)

            branch_list = {"source": "github", "commit": "a" * 40,
                           "note": "from origin/dev at " + "a" * 40}
            self_update = {"status": "check-failed", "from": "o" * 40, "to": "n" * 40,
                           "detail": "candidate origin/dev failed the self-check; running old code"}
            patches = [
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "STEPS", ["tui"]),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                mock.patch.object(rn, "ENGINE_MODE", "remote"),
                mock.patch.object(rn, "update_tree", fake_update_tree),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                run_dir = rn.run_branch("dev", 1, None, None, unavailable="probe reason",
                                        summary_only=True, branch_list=branch_list,
                                        self_update=self_update)
            finally:
                for patch in patches:
                    patch.stop()
            summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["branch_list"], branch_list)
            self.assertEqual(summary["self_update"], self_update)
            md = (run_dir / "summary.md").read_text(encoding="utf-8")
            self.assertIn("origin/dev", md)
            self.assertIn("Runner self-update", md)
            self.assertTrue((run_dir / "DONE").is_file())

    def test_run_branch_summary_names_the_engine_commits_from_the_dispatcher(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            fake_update_tree = _fake_update_tree(["walk"], "c" * 40)

            commits = {"engine": "e" * 40, "content": "f" * 40}
            patches = [
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "STEPS", ["tui"]),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                mock.patch.object(rn, "ENGINE_MODE", "remote"),
                mock.patch.object(rn, "ENGINE_COMMITS_RAW", json.dumps(commits)),
                mock.patch.object(rn, "update_tree", fake_update_tree),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                run_dir = rn.run_branch("dev", 1, None, None, unavailable="probe reason",
                                        summary_only=True)
            finally:
                for patch in patches:
                    patch.stop()
            summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["engine"]["commits"], commits)
            md = (run_dir / "summary.md").read_text(encoding="utf-8")
            self.assertIn("- Engine commits: engine `" + "e" * 40 + "`, content `"
                          + "f" * 40 + "`", md)


class UnchangedRunTests(unittest.TestCase):
    branch_list = {"source": "cli", "commit": "", "note": "from --branch"}
    self_update = {"status": "disabled", "from": "r" * 40, "to": "r" * 40,
                   "detail": "self-update disabled"}

    def run_attempt(self, *, previous=True, previous_external=False,
                    previous_commit="c" * 40, current_commit="c" * 40,
                    previous_cells=("walk", "cook_bot"), previous_cells_file=None,
                    current_cells_file=None, current_only=None, previous_result="PASS",
                    previous_build_ok=True, previous_build_ran=True, previous_done=True,
                    runner_changed=False, current_engine_pristine=None,
                    current_engine_identity={"engine": "engine-a", "content": "content-a"},
                    previous_engine_identity={"engine": "engine-a", "content": "content-a"},
                    env=None):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            fake_update_tree = _fake_update_tree(["walk", "cook_bot"], current_commit)

            actual_git_head = rn.git_head

            def stable_git_head(path):
                if path == rn.RUNNER_REPO:
                    return "a" * 9
                return actual_git_head(path)
            patches = [
                mock.patch.object(rn, "git_head", stable_git_head),
                mock.patch.object(rn, "ROOT", root),
                mock.patch.object(rn, "RUNS_ROOT_OVERRIDE", None),
                mock.patch.object(rn, "JOB", "main"),
                mock.patch.object(rn, "STEPS", ["tui"]),
                mock.patch.object(rn, "RUN_DEADLINE_S", 0),
                mock.patch.object(rn, "FRESH_TREES", False),
                mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                mock.patch.object(rn, "ENGINE_MODE", "local"),
                mock.patch.object(rn, "local_engine_identity",
                                  return_value=current_engine_identity, create=True),
                mock.patch.object(rn, "update_tree", fake_update_tree),
                mock.patch.object(rn, "guard_disk", lambda *_args: None),
                mock.patch.object(rn, "check_rs2b0t_api_drift",
                                  lambda *_args: {"status": "unavailable",
                                                  "reason": "not checked in test"}),
                mock.patch.object(rn, "log", lambda _message: None),
            ]
            for patch in patches:
                patch.start()
            try:
                previous_dir = None
                if previous:
                    previous_root = root / ("previous-runs" if previous_external else "runs")
                    previous_dir = previous_root / f"2026-11-18-dev-{previous_commit[:9]}{rn.RUN_SUFFIX}"
                    previous_dir.mkdir(parents=True)
                    rows = [
                        {"cell": cell, "frontend": "tui",
                         "renderer": "gpu" if rn.GPU_CELLS.search(cell) else "cpu",
                         "result": previous_result}
                        for cell in previous_cells
                    ]
                    summary = dict(
                        job="main", run=previous_dir.name, branch="dev",
                        commit=previous_commit[:9], commit_full=previous_commit,
                        revision=int(rn.REVISION), cells_file=previous_cells_file,
                        branch_list=self.branch_list, self_update=self.self_update,
                        **rn.platform_id(),
                        catalog_commit=rn.git_head(rn.CATALOG),
                        runner_commit=rn.git_head(rn.RUNNER_REPO),
                        profile=rn.PROFILE, parallel=1, cell_cap_s=rn.CELL_CAP_S,
                        cell_caps_s=rn.CELL_CAPS_S, run_deadline_s=0,
                        wall_s=1.0, interrupted=False, quiet_lock=None,
                        build={"ok": previous_build_ok, "ran": previous_build_ran},
                        engine={"status": rn.LOCAL_ENGINE_STATUS, "mode": "local",
                                "source": rn.engine_source(),
                                "identity": previous_engine_identity},
                        steps={"tui": {"status": "ran: 2", "deadline_s": rn.STEP_DEADLINE_S["tui"]}},
                        cells=rows,
                    )
                    (previous_dir / "summary.json").write_text(
                        json.dumps(summary), encoding="utf-8")
                    if previous_done:
                        (previous_dir / "DONE").write_text("finished\n", encoding="utf-8")

                if runner_changed:
                    real_git_head = rn.git_head

                    def changed_git_head(path):
                        if path == rn.RUNNER_REPO:
                            return "b" * 9
                        return real_git_head(path)

                    patch = mock.patch.object(rn, "git_head", changed_git_head)
                    patch.start()
                    patches.append(patch)
                if current_engine_pristine is not None:
                    patch = mock.patch.object(rn, "ENGINE_PRISTINE", current_engine_pristine)
                    patch.start()
                    patches.append(patch)
                if previous_external:
                    env = dict(env or {})
                    env["NIGHTLY_PREVIOUS_RUNS_ROOT"] = str(root / "previous-runs")
                if env:
                    patch = mock.patch.dict(os.environ, env)
                    patch.start()
                    patches.append(patch)

                run_dir = rn.run_branch(
                    "dev", 1, current_only, None, unavailable="test run",
                    only_exact=current_cells_file is not None, cells_file=current_cells_file,
                    branch_list=self.branch_list,
                    self_update=rn.supplied_self_update_info(self.self_update),
                )
                result = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
                artifacts = dict(
                    previous_name=previous_dir.name if previous_dir else None,
                    done=(run_dir / "DONE").is_file(),
                    manifest=(run_dir / "SHA256SUMS").is_file(),
                    has_cells_dir=(run_dir / "cells").exists(),
                    summary_md=(run_dir / "summary.md").read_text(encoding="utf-8"),
                )
                return result, artifacts
            finally:
                for patch in reversed(patches):
                    patch.stop()

    def test_a_complete_unchanged_run_writes_a_skip_summary_without_old_results(self):
        summary, artifacts = self.run_attempt()

        self.assertEqual(summary["status"], "SKIPPED-UNCHANGED")
        self.assertEqual(
            summary["engine"]["identity"],
            {"engine": "engine-a", "content": "content-a"},
        )
        self.assertEqual(summary["unchanged_from"], artifacts["previous_name"])
        self.assertEqual(summary["skipped_cells"], ["walk", "cook_bot"])
        self.assertFalse(summary["build"]["ran"])
        self.assertEqual(summary["cells"], [])
        self.assertFalse(artifacts["has_cells_dir"])
        self.assertTrue(artifacts["done"])
        self.assertTrue(artifacts["manifest"])
        self.assertIn("SKIPPED-UNCHANGED", artifacts["summary_md"])
        self.assertIn(artifacts["previous_name"], artifacts["summary_md"])

    def test_an_incomplete_previous_run_runs_again(self):
        cases = [
            {"previous_done": False},
            {"previous_result": "NOT_RUN"},
            {"previous_build_ok": False, "previous_build_ran": False},
        ]
        for options in cases:
            with self.subTest(options=options):
                summary, _ = self.run_attempt(**options)
                self.assertNotEqual(summary.get("status"), "SKIPPED-UNCHANGED")

    def test_changed_commit_or_cells_file_contents_runs_again(self):
        cases = [
            {"current_commit": "d" * 40},
            {"previous_cells_file": "cells-old.conf", "current_cells_file": "cells-new.conf",
             "current_only": ["walk", "cook_bot"]},
            {"previous_cells_file": "cells.conf", "current_cells_file": "cells.conf",
             "current_only": ["walk"]},
        ]
        for options in cases:
            with self.subTest(options=options):
                summary, _ = self.run_attempt(**options)
                self.assertNotEqual(summary.get("status"), "SKIPPED-UNCHANGED")

    def test_changed_runner_or_self_update_still_skips_unchanged_commit(self):
        summary, _ = self.run_attempt(runner_changed=True)
        self.assertEqual(summary["status"], "SKIPPED-UNCHANGED")

    def test_changed_engine_identity_runs_again(self):
        summary, _ = self.run_attempt(current_engine_pristine=Path("different-engine"))
        self.assertNotEqual(summary.get("status"), "SKIPPED-UNCHANGED")

    def test_changed_local_engine_identity_runs_again(self):
        summary, _ = self.run_attempt(
            current_engine_identity={"engine": "engine-b", "content": "content-a"}
        )
        self.assertNotEqual(summary.get("status"), "SKIPPED-UNCHANGED")
        self.assertEqual(
            summary["engine"]["identity"],
            {"engine": "engine-b", "content": "content-a"},
        )

    def test_unavailable_local_engine_identity_runs_again(self):
        summary, _ = self.run_attempt(current_engine_identity=None)
        self.assertNotEqual(summary.get("status"), "SKIPPED-UNCHANGED")

    def test_staged_previous_run_root_is_searched(self):
        summary, _ = self.run_attempt(previous_external=True)
        self.assertEqual(summary["status"], "SKIPPED-UNCHANGED")

    def test_mac_guest_path_does_not_change_engine_identity(self):
        summary, _ = self.run_attempt(
            current_engine_pristine=Path("/fresh/guest/nightly/engine-pristine")
        )
        self.assertEqual(summary["status"], "SKIPPED-UNCHANGED")

    def test_changed_staged_runner_commit_still_skips_unchanged_commit(self):
        summary, _ = self.run_attempt(env={"NIGHTLY_RUNNER_COMMIT": "f" * 40})
        self.assertEqual(summary["status"], "SKIPPED-UNCHANGED")

    def test_changed_self_update_state_still_skips_unchanged_commit(self):
        update_info = {
            "status": "current", "from": "a" * 40, "to": "a" * 40,
            "detail": "already current",
        }
        summary, _ = self.run_attempt(env={"NIGHTLY_SELF_UPDATE_INFO": json.dumps(update_info)})
        self.assertEqual(summary["status"], "SKIPPED-UNCHANGED")

    def test_quester_path_cells_discover_env_and_parse_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths_dir = root / "crates" / "script" / "paths" / "289"
            paths_dir.mkdir(parents=True)
            (paths_dir / "index.json").write_text(json.dumps({"schema": 1, "paths": [
                {"id": "cook", "file": "cook.json"},
                {"id": "mm", "file": "mm.json"},
                {"id": "legends", "file": "legends.json"},
                {"id": "blackarmgang", "file": "blackarmgang.json"},
                {"id": "hauntedmine", "unavailable": "not on server"},
            ]}), encoding="utf-8")
            (paths_dir / "mm.json").write_text(json.dumps({"id": "mm"}), encoding="utf-8")
            (paths_dir / "legends.json").write_text(json.dumps({"id": "legends"}), encoding="utf-8")
            (paths_dir / "blackarmgang.json").write_text(
                json.dumps({"id": "blackarmgang", "partner": {"role": "phoenix"}}), encoding="utf-8")
            cells = rn.discover_quester_path_cells(root)
            self.assertEqual(cells, ["quester_path_mm", "quester_path_legends"])
            catalog = ["walk", "quester_path_mm"]
            self.assertEqual(rn.extend_quest_cells(catalog, root), ["walk", *cells])
            with mock.patch.object(rn, "INCLUDE_QUESTS", False):
                self.assertEqual(rn.extend_quest_cells(catalog, root), catalog)
                with mock.patch.object(rn, "JOB", "quest"):
                    self.assertEqual(rn.extend_quest_cells(catalog, root), ["walk", *cells])
            with mock.patch.object(rn, "REVISION", "274"):
                self.assertEqual(rn.extend_quest_cells(catalog, root), catalog)
            env = rn.cell_env(root / "h", root / "t", root / "e", "quester_path_mm", "nq",
                              shared_engine_parallel=True)
            self.assertEqual(env["QUESTER_PATH"], "mm")
            self.assertEqual(env["QUESTER_SUSTAIN_RUN"], "1")
            self.assertEqual(env["QUESTER_PATH_DEADLINE_S"], "2700")
            self.assertEqual(env["QUESTER_SEED_MODE"], "exec")
            self.assertEqual(env["QUESTER_ALLOW_UNQUALIFIED"], "1")
            self.assertNotIn("QUESTER_TICK_MS", env)
            cmd = rn.tui_cmd(Path("/bin/tui-play"), "quester_path_mm")
            self.assertIn("script_quester_path", cmd)
            row = rn.CellResult(cell="quester_path_mm", result="NOT_RUN", branch="dev",
                                commit="abc", platform="linux-x86_64")
            receipt = rn.apply_cell_outcome(
                row, "quester_path_mm", "tui",
                'PASS: live quester_path {"scenario":"quester_path","outcome":"PASS","ticks":42}\n',
                "", "", False, False, 2800,
            )
            self.assertIsNotNone(receipt)
            self.assertEqual(row.result, "PASS")
            self.assertEqual(row.ticks, 42)

    def test_rerun_override_forces_a_full_run(self):
        summary, _ = self.run_attempt(env={"NIGHTLY_RERUN_UNCHANGED": "1"})
        self.assertNotEqual(summary.get("status"), "SKIPPED-UNCHANGED")


class LocalEngineIdentityTests(unittest.TestCase):
    def make_git_root(self, path: Path) -> None:
        path.mkdir(parents=True)
        git("init", "-q", cwd=path)
        (path / "source.txt").write_text("initial\n", encoding="utf-8")
        git("add", ".", cwd=path)
        git("-c", "user.name=test", "-c", "user.email=test@example.invalid",
            "commit", "-qm", "initial", cwd=path)

    def test_identity_tracks_tracked_and_untracked_content(self):
        with tempfile.TemporaryDirectory() as tmp:
            pristine = Path(tmp) / "engine-pristine"
            engine = pristine / "engine"
            content = pristine / "content"
            self.make_git_root(engine)
            self.make_git_root(content)

            with mock.patch.object(rn, "ENGINE_PRISTINE", pristine), \
                    mock.patch.object(rn, "ENGINE_MODE", "local"):
                clean = rn.local_engine_identity()
                self.assertIsNotNone(clean)

                (engine / "source.txt").write_text("changed\n", encoding="utf-8")
                tracked_dirty = rn.local_engine_identity()
                self.assertIsNotNone(tracked_dirty)
                self.assertEqual(clean["engine"]["head"], tracked_dirty["engine"]["head"])
                self.assertTrue(tracked_dirty["engine"]["dirty"])
                self.assertNotEqual(clean, tracked_dirty)

                extra = content / "extra.txt"
                extra.write_text("first\n", encoding="utf-8")
                first_untracked = rn.local_engine_identity()
                extra.write_text("second\n", encoding="utf-8")
                second_untracked = rn.local_engine_identity()
                self.assertNotEqual(first_untracked, second_untracked)

    def test_local_git_heads_name_the_commits_before_the_environment(self):
        with tempfile.TemporaryDirectory() as tmp:
            pristine = Path(tmp) / "engine-pristine"
            self.make_git_root(pristine / "engine")
            self.make_git_root(pristine / "content")
            with mock.patch.object(rn, "ENGINE_PRISTINE", pristine), \
                    mock.patch.object(rn, "ENGINE_MODE", "local"), \
                    mock.patch.object(rn, "ENGINE_COMMITS_RAW",
                                      json.dumps({"engine": "e" * 40, "content": "f" * 40})):
                identity = rn.local_engine_identity()
            self.assertIsNotNone(identity)
            self.assertEqual(rn.engine_commits(identity), {
                "engine": identity["engine"]["head"],
                "content": identity["content"]["head"],
            })


class EngineCommitsTests(unittest.TestCase):
    engine = "ab" * 20
    content = "cd" * 20

    def test_dispatcher_commits_are_used_without_a_local_identity(self):
        raw = json.dumps({"engine": self.engine, "content": self.content})
        with mock.patch.object(rn, "ENGINE_COMMITS_RAW", raw):
            self.assertEqual(rn.engine_commits(None),
                             {"engine": self.engine, "content": self.content})

    def test_same_repository_flag_is_kept_when_both_names_are_one_commit(self):
        raw = json.dumps({"engine": self.engine, "content": self.engine,
                          "same_repository": True})
        with mock.patch.object(rn, "ENGINE_COMMITS_RAW", raw):
            self.assertEqual(rn.engine_commits(None), {
                "engine": self.engine, "content": self.engine, "same_repository": True})

    def test_absent_or_malformed_dispatcher_commits_are_not_recorded(self):
        cases = [
            "",
            "not json",
            json.dumps({"engine": self.engine}),
            json.dumps({"engine": self.engine, "content": self.content, "extra": self.engine}),
            json.dumps({"engine": self.engine.upper(), "content": self.content}),
            json.dumps({"engine": "ab" * 19, "content": self.content}),
            json.dumps({"engine": 1, "content": self.content}),
            json.dumps([self.engine, self.content]),
            json.dumps({"engine": self.engine, "content": self.content,
                        "same_repository": True}),
            json.dumps({"engine": self.engine, "content": self.engine,
                        "same_repository": False}),
            json.dumps({"engine": self.engine, "content": self.engine,
                        "same_repository": "yes"}),
            json.dumps({"engine": self.engine, "content": self.engine,
                        "same_repository": 1}),
        ]
        for raw in cases:
            with self.subTest(raw=raw), \
                    mock.patch.object(rn, "ENGINE_COMMITS_RAW", raw), \
                    mock.patch.object(rn, "log", lambda _message: None):
                self.assertIsNone(rn.engine_commits(None))

    def test_commits_text_says_when_nothing_is_recorded(self):
        self.assertEqual(rn.engine_commits_text(None), "not recorded")
        self.assertEqual(
            rn.engine_commits_text({"engine": self.engine, "content": self.content}),
            f"engine `{self.engine}`, content `{self.content}`")

    def test_commits_text_says_when_one_repository_holds_both_trees(self):
        self.assertEqual(
            rn.engine_commits_text({"engine": self.engine, "content": self.engine,
                                    "same_repository": True}),
            f"engine `{self.engine}`, content `{self.engine}` (same repository)")


class RunDeadlineDefaultTests(unittest.TestCase):
    def test_windows_main_has_no_default_whole_night_deadline(self):
        env = {key: value for key, value in os.environ.items() if not key.startswith("NIGHTLY_")}
        env["NIGHTLY_JOB"] = "main"
        probe = "import run_nightly as rn; print(rn.IS_WINDOWS, rn.JOB, rn.RUN_DEADLINE_S)"
        if os.name == "nt":
            # A real Windows host already has the real pathlib and msvcrt and
            # os.name == "nt"; forcing a PosixPath stand-in there would fail with
            # "cannot instantiate 'PosixPath' on your system", so import directly.
            code = probe
        else:
            # Elsewhere the runner is made to believe it is Windows: a PosixPath
            # stand-in for Path, an empty msvcrt, and os.name/sys.platform set to
            # Windows after the standard modules are already imported.
            code = (
                "import argparse, concurrent.futures, datetime, hashlib, json, os, pathlib, "
                "platform, re, shutil, signal, socket, stat, statistics, subprocess, sys, tarfile, "
                "tempfile, threading, time, types, typing, urllib.request, zoneinfo; "
                "fake_pathlib = types.ModuleType('pathlib'); "
                "fake_pathlib.__dict__.update(pathlib.__dict__); "
                "fake_pathlib.Path = pathlib.PosixPath; sys.modules['pathlib'] = fake_pathlib; "
                "sys.modules['msvcrt'] = types.ModuleType('msvcrt'); "
                "os.name = 'nt'; sys.platform = 'win32'; "
                + probe
            )
        result = subprocess.run([sys.executable, "-c", code], cwd=HERE, env=env,
                                capture_output=True, text=True)

        self.assertEqual(result.returncode, 0, result.stderr)

        self.assertEqual(result.stdout.strip(), "True main 0")


class MorningCutoffTests(unittest.TestCase):
    def test_cell_scheduler_finishes_active_cell_but_does_not_start_after_cutoff(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            calls = []
            base = rn.CellResult(
                cell="", result="NOT_RUN", branch="dev", commit="abcdef123",
                platform="macOS",
            )

            run_cell = _fake_run_cell(calls)

            with mock.patch.object(rn, "cutoff_reached", side_effect=[False, False, True]), \
                    mock.patch.object(rn, "run_cell", side_effect=run_cell):
                rows = rn.run_cells(
                    "tui", root / "tui-play", ["first", "second", "third"],
                    root / "run", root / "work", base, 1, time.monotonic() + 60, "dev",
                )

            self.assertEqual(calls, ["first", "second"])
            self.assertEqual({row.cell: row.result for row in rows}, {
                "first": "PASS", "second": "PASS", "third": "NOT_RUN",
            })
            self.assertIn("cutoff", next(row.reason for row in rows if row.cell == "third"))


class CellSchedulingTests(unittest.TestCase):
    def test_both_frontends_dispatch_in_one_hint_order_and_write_separate_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = rn.CellResult("", "NOT_RUN", "dev", "abc", "test")
            completed = []
            # Expired step deadlines exercise real worker dispatch and filesystem
            # results without launching a frontend. One worker makes ordering exact.
            batches = {name: rn.CellBatch(name, root / name, ["a", "b"], 0, completed)
                       for name in ("panel", "tui")}
            hints = {"panel": {"a": 30, "b": 10}, "tui": {"a": 20, "b": 40}}
            with mock.patch.object(rn, "CELL_RUNTIME_HINTS_S", hints):
                rn.run_cell_batches(batches, root, root / "work", base, 1, "dev")
            self.assertEqual([(row.frontend, row.cell) for row in completed],
                             [("tui", "b"), ("panel", "a"), ("tui", "a"), ("panel", "b")])
            for row in completed:
                folder = "panel-cells" if row.frontend == "panel" else "cells"
                result = json.loads((root / folder / row.cell / "result.json").read_text())
                self.assertEqual(result["result"], "NOT_RUN")
                self.assertIn(f"step {row.frontend}", result["reason"])

    def test_busy_panel_or_shared_slot_does_not_block_a_private_tui_world(self):
        batches = {name: rn.CellBatch(name, Path(name), ["pair_walk", "quester_cook"], 0, [])
                   for name in ("panel", "tui")}
        hints = {"panel": {"pair_walk": 40, "quester_cook": 30}, "tui": {"pair_walk": 20}}
        with mock.patch.object(rn, "LOCKSTEP", True), mock.patch.object(rn, "CELL_RUNTIME_HINTS_S", hints):
            queues = rn._cell_queues(batches, None)
            self.assertEqual(rn._next_queue(queues, batches, True), ("panel", False))
            self.assertEqual(rn._next_queue(queues, batches, False), ("panel", True))
            batches["panel"].active = rn.PANEL_PARALLEL
            self.assertEqual(rn._next_queue(queues, batches, True), ("tui", False))
            self.assertEqual(rn._next_queue(queues, batches, False), ("tui", True))

    def test_shared_engine_never_overlaps_duplicate_cells_but_runs_independent_concurrently(self):
        def _record_run(batches, **opts):
            intervals = []

            condition = threading.Condition()
            in_flight: set = set()

            def fake_run_cell(cell, frontend, _binary, _run_dir, _work, _base, _deadline, **_kwargs):
                started = time.monotonic()
                with condition:
                    in_flight.add((frontend, cell))
                    # Hold the first cell until a second is in flight, so the
                    # recorded intervals genuinely overlap; the timeout keeps
                    # a lone cell from hanging if dispatch serialises it.
                    condition.wait_for(lambda: len(in_flight) >= 2, timeout=2.0)
                    condition.notify_all()
                # Stay in flight past the peer's rendezvous release so the
                # peer's recorded interval overlaps this one, not merely
                # touches it.
                time.sleep(0.05)
                with condition:
                    in_flight.discard((frontend, cell))
                    condition.notify_all()
                    intervals.append((frontend, cell, started, time.monotonic()))
                return rn.CellResult(cell=cell, result="PASS", branch="dev",
                                     commit="abcdef123", platform="macOS", frontend=frontend)

            with mock.patch.object(rn, "LOCKSTEP", False), \
                    mock.patch.object(rn, "cutoff_reached", return_value=False), \
                    mock.patch.object(rn, "run_cell", side_effect=fake_run_cell):
                rn.run_cell_batches(batches, Path("/run"), Path("/work"),
                                    rn.CellResult("", "NOT_RUN", "dev", "abc", "test"), 4, "dev", **opts)
            return intervals

        def _overlaps(a, b):
            return a[2] < b[3] and b[2] < a[3]

        # Asymmetric hints force the first shared-engine wave to mix
        # frontends: panel:sheep and tui:cook dispatch first (panel wins the
        # tie), then panel:walk while tui:cook is still in flight. tui:sheep
        # must wait for panel:sheep to finish.
        hints = {"panel": {"sheep": 40, "walk": 30, "cook": 20},
                 "tui": {"cook": 40, "walk": 30, "sheep": 20}}
        with mock.patch.object(rn, "CELL_RUNTIME_HINTS_S", hints):
            batches = {name: rn.CellBatch(name, Path(name), ["sheep", "walk", "cook"], 0, [])
                       for name in ("panel", "tui")}
            shared = _record_run(batches, engine_slots=[])
            slots = [("127.0.0.1", 43596, 82), ("127.0.0.1", 43597, 83)]
            batches = {name: rn.CellBatch(name, Path(name), ["sheep", "walk", "cook"], 0, [])
                       for name in ("panel", "tui")}
            dedicated = _record_run(batches, engine_slots=slots)

        self.assertEqual(len(shared), 6)
        self.assertEqual(len(dedicated), 6)
        by_pair = {(frontend, cell): (frontend, cell, start, end) for frontend, cell, start, end in shared}
        self.assertFalse(_overlaps(by_pair[("panel", "sheep")], by_pair[("tui", "sheep")]))
        self.assertTrue(_overlaps(by_pair[("panel", "walk")], by_pair[("tui", "cook")]))
        # Dedicated slots preserve full concurrency: some independent pair
        # overlaps (no shared-engine dedup is applied to leased worlds).
        self.assertTrue(any(_overlaps(a, b) for a in dedicated for b in dedicated
                            if a[0] != b[0] and a[1] != b[1]))

    def test_runtime_hints_are_sorted_first_with_stable_fallback(self):
        cells = ["unknown-a", "tie-a", "large", "unknown-b", "tie-b", "middle"]
        hints = {"tui": {"large": 30, "middle": 10, "tie-a": 5, "tie-b": 5}}

        with mock.patch.object(rn, "CELL_RUNTIME_HINTS_S", hints):
            self.assertEqual(
                rn.schedule_cells(cells, "tui"),
                ["large", "middle", "tie-a", "tie-b", "unknown-a", "unknown-b"],
            )
            self.assertEqual(rn.schedule_cells(cells, "panel"), cells)
            self.assertEqual(rn.schedule_cells(cells, "unknown"), cells)

    def test_run_cells_dispatches_hint_order_without_changing_coverage(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cells = ["short", "long", "unmeasured"]
            calls = []
            base = rn.CellResult(
                cell="", result="NOT_RUN", branch="dev", commit="abcdef123",
                platform="macOS",
            )

            run_cell = _fake_run_cell(calls)

            with mock.patch.object(rn, "CELL_RUNTIME_HINTS_S", {"tui": {"long": 30}}), \
                    mock.patch.object(rn, "cutoff_reached", return_value=False), \
                    mock.patch.object(rn, "run_cell", side_effect=run_cell):
                rows = rn.run_cells(
                    "tui", root / "tui-play", cells, root / "run", root / "work",
                    base, 1, time.monotonic() + 60, "dev",
                )

            self.assertEqual(calls, ["long", "short", "unmeasured"])
            self.assertCountEqual([row.cell for row in rows], cells)

    def test_cell_cutoff_still_marks_all_unstarted_hinted_cells_not_run(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            calls = []
            base = rn.CellResult(
                cell="", result="NOT_RUN", branch="dev", commit="abcdef123",
                platform="macOS",
            )

            run_cell = _fake_run_cell(calls)

            with mock.patch.object(rn, "CELL_RUNTIME_HINTS_S", {"tui": {"long": 30}}), \
                    mock.patch.object(rn, "cutoff_reached", side_effect=[False, True]), \
                    mock.patch.object(rn, "run_cell", side_effect=run_cell):
                rows = rn.run_cells(
                    "tui", root / "tui-play", ["short", "long", "later"],
                    root / "run", root / "work", base, 1, time.monotonic() + 60, "dev",
                )

            self.assertEqual(calls, ["long"])
            self.assertEqual({row.cell: row.result for row in rows}, {
                "long": "PASS", "short": "NOT_RUN", "later": "NOT_RUN",
            })
            self.assertTrue(all("cutoff" in row.reason for row in rows if row.cell != "long"))


class LockstepCellTests(unittest.TestCase):
    def test_lockstep_excludes_companions_timing_and_proxy_reruns(self):
        for cell in ("quester_queue", "quester_cook_login", "quester_path_mm", "walk", "alcher"):
            self.assertTrue(rn.lockstep_eligible(cell), cell)
        for cell in ("pair_duel", "jive_kq_four", "nav_door", "flax_runner", "script_trade",
                     "mule_crafter_air", "nature_crafter_air", "duel_arena", "clue_duel_3554",
                     "relog", "latency_50", "world_boundary", "rate_limit_login", "render_smoke"):
            self.assertFalse(rn.lockstep_eligible(cell), cell)
        with mock.patch.object(rn, "LOCKSTEP", True):
            self.assertFalse(rn.uses_lockstep("walk", "latency"))

    def test_private_world_uses_fresh_ports_local_saves_and_matching_frontend_endpoints(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "engine"
            (source / "src/engine").mkdir(parents=True)
            (source / "src/app.ts").touch()
            (source / "src/engine/World.ts").write_text("process.env.LOCKSTEP_SOCK", encoding="utf-8")
            self.assertEqual(rn.lockstep_source(root), source.resolve())
            self.assertEqual(rn.lockstep_source(source), source.resolve())
            config = source / "data/config/world.json"
            config.parent.mkdir(parents=True)
            original = {"node": {"port": 44594}, "web": {"port": 1080}, "build": {"startup": True}}
            config.write_text(json.dumps(original), encoding="utf-8")
            (source / "db.sqlite").write_bytes(b"pristine")
            with rn._lease_world(root / "one") as world, rn._lease_world(root / "two") as other:
                self.assertEqual(len(set((*world[1:], *other[1:]))), 8)
                rn.stage_lockstep_world(source, world)
                staged = json.loads((world.engine_dir / "data/config/world.json").read_text())
                self.assertEqual(staged["node"]["port"], world.game)
                self.assertEqual(staged["web"]["port"], world.web)
                self.assertEqual(staged["web"]["managementPort"], world.management)
                self.assertFalse(staged["build"]["startup"])
                (world.engine_dir / "db.sqlite").write_bytes(b"one")
                self.assertEqual((source / "db.sqlite").read_bytes(), b"pristine")
                self.assertEqual(json.loads(config.read_text()), original)
                env = rn.cell_env(root / "h", root / "t", root / "e", "quester_path_mm", "np", world=world)
                self.assertEqual(env["BOT_LOCKSTEP_SOCK"], f"tcp://127.0.0.1:{world.control}")
                engine_env = rn.lockstep_env(world)
                self.assertEqual(engine_env["LOCKSTEP_SOCK"], env["BOT_LOCKSTEP_SOCK"])
                self.assertNotEqual(engine_env["HOME"], env["HOME"])
                self.assertNotIn("LOCKSTEP_SOCK", env)
                self.assertNotIn("BOT_LOCKSTEP_SOCK", engine_env)
                self.assertEqual(env["QUESTER_PATH"], "mm")
                self.assertNotIn("QUESTER_TICK_MS", env)
                for command in (rn.tui_cmd, rn.panel_cmd):
                    args = command(Path("frontend"), "quester_path_mm", world=world)
                    for flag, expected in (("--engine", env["ENGINE_DIR"]), ("--port", str(world.game)),
                                           ("--http-port", str(world.web)), ("--host", "127.0.0.1"),
                                           ("--asset-host", "127.0.0.1")):
                        self.assertEqual(args[args.index(flag) + 1], expected)

    def test_unified_steps_skip_shared_engine_and_keep_independent_deadlines_and_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            steps = {"panel": {}, "tui": {}}
            state = dict(cell_steps=list(steps), steps=steps, unavailable=None, build_ok=True,
                         binaries={name: root / name for name in steps}, branch="dev", parallel=2,
                         cell_base=rn.CellResult("", "NOT_RUN", "dev", "abc", "test"),
                         cells=["walk", "quester_cook", "render_smoke"], skips={"render_smoke": "visual only"},
                         run_dir=root, work=root / "work")
            with (mock.patch.object(rn, "LOCKSTEP", True), mock.patch.object(rn, "LOCKSTEP_ENGINE", None),
                  mock.patch.object(rn, "REQUIRE_CONSOLE", False),
                  mock.patch.object(rn, "STEP_DEADLINE_S", {"panel": 0, "tui": 60})):
                rn._cell_steps(state)
            for key, name, result in (("panel", "panel", "NOT_RUN"), ("results", "tui", "UNAVAILABLE")):
                self.assertEqual([row.cell for row in state[key]], state["cells"])
                self.assertEqual([row.result for row in state[key]], [result, result, "SKIP"])
                self.assertIn(f"{result} 2", steps[name]["status"])
                self.assertIn("SKIP 1", steps[name]["status"])
                self.assertGreaterEqual(steps[name]["wall_s"], 0)

    def test_launch_failure_is_a_cell_result_and_releases_stage(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / "data/config/world.json"
            config.parent.mkdir(parents=True)
            config.write_text('{"node":{},"web":{},"build":{}}', encoding="utf-8")
            base = rn.CellResult("", "NOT_RUN", "dev", "abc", "test")
            with (mock.patch.object(rn, "LOCKSTEP", True),
                  mock.patch.object(rn, "LOCKSTEP_ENGINE", root),
                  mock.patch.dict(os.environ, {"NODE_BIN": sys.executable})):
                result = rn.run_cell("walk", "panel", root / "frontend", root, root / "work",
                                     base, time.monotonic() + 10)
            self.assertEqual(result.result, "UNAVAILABLE")
            self.assertIn("lockstep engine exited", result.reason)
            self.assertEqual(list((root / "work").iterdir()), [])


class EngineSlotPoolTests(unittest.TestCase):
    def test_parse_engine_slots_accepts_pairs_and_hosts_and_rejects_bad_input(self):
        self.assertEqual(
            rn.parse_engine_slots("43596:82, 127.0.0.2:43597:83", "127.0.0.1"),
            [("127.0.0.1", 43596, 82), ("127.0.0.2", 43597, 83)],
        )
        self.assertEqual(rn.parse_engine_slots("   "), [])
        for bad in ("43596:82,43596:82", "43596", "43596:0", "43596:abc", "43596:82,"):
            with self.assertRaises(ValueError, msg=bad):
                rn.parse_engine_slots(bad)

    def test_engine_flags_distinguishes_dedicated_slot_from_latency_proxy(self):
        with mock.patch.object(rn, "ENGINE_HOST", "127.0.0.1"), \
                mock.patch.object(rn, "GAME_PORT", 44594), \
                mock.patch.object(rn, "HTTP_PORT", 1080):
            self.assertEqual(
                rn.engine_flags(43596, http_port=82, host="127.0.0.1"),
                ["--host", "127.0.0.1", "--port", "43596", "--asset-host", "127.0.0.1", "--http-port", "82"],
            )
            self.assertEqual(
                rn.engine_flags(49999),
                ["--host", "127.0.0.1", "--port", "49999", "--asset-host", "127.0.0.1", "--http-port", "1080"],
            )

    def test_engine_check_verifies_every_configured_slot_and_fails_closed(self):
        slots = [("127.0.0.1", 43596, 82), ("127.0.0.1", 43597, 83)]
        with mock.patch.object(rn, "ENGINE_SLOTS", slots), \
                mock.patch.object(rn, "ENGINE_LABEL", "Engine A"):
            with mock.patch.object(
                rn, "_check_engine_endpoint",
                side_effect=[(True, "127.0.0.1:43596/82", "abcd" * 16), (True, "127.0.0.1:43597/83", "abcd" * 16)],
            ):
                ok, detail = rn.engine_check()
            self.assertTrue(ok)
            self.assertIn("2 slots", detail)
            self.assertIn("127.0.0.1:43597/83", detail)

            with mock.patch.object(
                rn, "_check_engine_endpoint",
                side_effect=[(True, "127.0.0.1:43596/82", "abcd" * 16), (False, "127.0.0.1:43597: refused", "")],
            ):
                ok, detail = rn.engine_check()
            self.assertFalse(ok)
            self.assertIn("43597", detail)

    def test_run_cells_leases_exclusive_slots_and_caps_parallelism_to_slot_count(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            slots = [("127.0.0.1", 43596, 82), ("127.0.0.1", 43597, 83)]
            lock = threading.Lock()
            active_slots: set[tuple[str, int, int]] = set()
            seen_slots: list[tuple[str, int, int]] = []
            max_active = 0
            base = rn.CellResult(
                cell="", result="NOT_RUN", branch="dev", commit="abcdef123",
                platform="macOS",
            )

            def run_cell(cell, *_args, **kwargs):
                nonlocal max_active
                slot = (kwargs["engine_host"], kwargs["game_port"], kwargs["http_port"])
                with lock:
                    self.assertNotIn(slot, active_slots, f"slot {slot} double-leased")
                    active_slots.add(slot)
                    seen_slots.append(slot)
                    max_active = max(max_active, len(active_slots))
                time.sleep(0.02)
                with lock:
                    active_slots.remove(slot)
                return rn.CellResult(
                    cell=cell, result="PASS", branch="dev", commit="abcdef123",
                    platform="macOS", wall_s=0.1,
                )

            with mock.patch.object(rn, "cutoff_reached", return_value=False), \
                    mock.patch.object(rn, "run_cell", side_effect=run_cell):
                rows = rn.run_cells(
                    "tui", root / "tui-play", ["a", "b", "c", "d"],
                    root / "run", root / "work", base, 6, time.monotonic() + 60, "dev",
                    engine_slots=slots,
                )

            self.assertEqual(len(rows), 4)
            self.assertEqual(max_active, 2)
            self.assertEqual(set(seen_slots), set(slots))


class FetchBranchTipTests(unittest.TestCase):
    """The branch-tip fetch moves origin/dev only. A submodule that origin moved
    past must not be fetched, because its source may be unreachable on a host."""

    IDENTITY = ("-c", "user.name=test", "-c", "user.email=test@example.invalid")

    def commit_all(self, repo: Path, message: str) -> None:
        git("add", ".", cwd=repo)
        git(*self.IDENTITY, "commit", "-qm", message, cwd=repo)

    def test_branch_fetch_does_not_recurse_into_an_unreachable_submodule(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sub = root / "sub"
            sub.mkdir()
            git("init", "-q", cwd=sub)
            (sub / "f").write_text("one\n", encoding="utf-8")
            self.commit_all(sub, "sub one")
            origin = root / "origin"
            origin.mkdir()
            git("init", "-q", cwd=origin)
            git("symbolic-ref", "HEAD", "refs/heads/dev", cwd=origin)
            git("-c", "protocol.file.allow=always", "submodule", "add", str(sub), "vendor/sub", cwd=origin)
            self.commit_all(origin, "add submodule")
            runner = root / "runner"
            git("-c", "protocol.file.allow=always", "clone", "-q", "--recurse-submodules",
                str(origin), str(runner), cwd=root)
            git("config", "fetch.recurseSubmodules", "on-demand", cwd=runner)
            git("config", "protocol.file.allow", "always", cwd=runner)
            (sub / "f").write_text("two\n", encoding="utf-8")
            self.commit_all(sub, "sub two")
            git("-c", "protocol.file.allow=always", "pull", "-q", cwd=origin / "vendor" / "sub")
            self.commit_all(origin, "bump submodule")
            tip = git("rev-parse", "HEAD", cwd=origin)
            shutil.move(str(sub), str(root / "sub.moved"))
            self.assertEqual(rn.fetch_branch_tip(runner), tip)

    def test_prune_local_trims_local_data_cache_to_newest_entries_and_stale_tmp(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache = root / "local-data-cache"
            cache.mkdir()
            now = time.time()
            names = [f"entry{i}" for i in range(6)]
            for idx, name in enumerate(names):
                d = cache / name
                d.mkdir()
                os.utime(d, (now - (6 - idx) * 60, now - (6 - idx) * 60))
            stale_tmp = cache / ".tmp-abandoned"
            stale_tmp.mkdir()
            os.utime(stale_tmp, (now - 90000, now - 90000))
            fresh_tmp = cache / ".tmp-active"
            fresh_tmp.mkdir()
            os.utime(fresh_tmp, (now - 60, now - 60))
            with mock.patch.object(rn, "ROOT", root), \
                 mock.patch.object(rn, "KEEP_LOCAL_DATA_CACHE", 4):
                rn.prune_local()
            remaining = sorted(p.name for p in cache.iterdir())
            self.assertEqual(remaining, [".tmp-active", "entry2", "entry3", "entry4", "entry5"])

if __name__ == "__main__":
    unittest.main()
