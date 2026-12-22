#!/usr/bin/env python3
"""Tests for the host controller that runs the Mac nightly in Tart."""
from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

if os.name == "nt":
    raise unittest.SkipTest("macOS nightly controller tests require POSIX")

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from nightly_testutils import (
    assert_real_checkout_unchanged,
    enable_update_env,
    make_branch_repo as shared_make_branch_repo,
    record_real_checkout_state,
    throwaway_only_self_update,
)
SPEC = importlib.util.spec_from_file_location("nightly_mac_guest", HERE / "nightly-mac-guest.py")
if SPEC is None or SPEC.loader is None:
    raise RuntimeError("cannot load nightly-mac-guest.py")
nightly = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = nightly
SPEC.loader.exec_module(nightly)


_THROWAWAY_ROOT = Path(tempfile.gettempdir()).resolve()
_real_maybe_self_update = nightly.maybe_self_update


def _throwaway_only_maybe_self_update(repo, *args, **kwargs):
    """The test-only self-update gate: only throwaway repos may be updated."""
    return throwaway_only_self_update(_real_maybe_self_update, repo, *args, **kwargs)


nightly.maybe_self_update = _throwaway_only_maybe_self_update


def _record_real_checkout_state():
    """HEAD, branch and worktree state of the real checkout, if any."""
    return record_real_checkout_state(HERE.parent.parent)


_REAL_CHECKOUT_STATE = _record_real_checkout_state()


def tearDownModule():
    """No test may touch the real checkout this file runs from."""
    if _REAL_CHECKOUT_STATE is None:
        return
    assert_real_checkout_unchanged(_REAL_CHECKOUT_STATE, HERE.parent.parent)


def git(*args, cwd=None):
    return subprocess.run(
        ["git", *args], cwd=cwd, check=True, capture_output=True, text=True
    ).stdout.strip()


def commit_all(repo: Path) -> str:
    """Commit every file under an initialized repository and return its HEAD."""
    git("add", ".", cwd=repo)
    git("-c", "user.name=nightly-test", "-c", "user.email=nightly@example.invalid",
        "commit", "-qm", "initial", cwd=repo)
    return git("rev-parse", "HEAD", cwd=repo)


def make_source(root: Path) -> Path:
    source = root / "source"
    subprocess.run(["git", "init", "-q", str(source)], check=True)
    git("symbolic-ref", "HEAD", "refs/heads/dev", cwd=source)
    (source / "source.txt").write_text("source\n", encoding="utf-8")
    git("add", ".", cwd=source)
    git("-c", "user.name=nightly-test", "-c", "user.email=nightly@example.invalid",
        "commit", "-qm", "initial", cwd=source)
    git("branch", "release/0.2.6", cwd=source)
    return source


@contextlib.contextmanager
def local_timezone(name: str):
    """Pin the process timezone for the block and restore it afterwards.

    Cutoff assertions compare local-time results, so those tests must not
    depend on the runner's zone. `time.tzset` is POSIX-only; without it the
    tests that use this skip.
    """
    if not hasattr(time, "tzset"):
        raise unittest.SkipTest("local timezone override requires time.tzset")
    previous = os.environ.get("TZ")
    os.environ["TZ"] = name
    time.tzset()
    try:
        yield
    finally:
        if previous is None:
            os.environ.pop("TZ", None)
        else:
            os.environ["TZ"] = previous
        time.tzset()


class SourcePinTests(unittest.TestCase):
    def test_defaults_to_configured_release_then_dev(self):
        # Parses the branch file format (comments and blank lines skipped, order kept), not the
        # current release line, so the release roll-over does not need a test edit.
        self.assertIsNone(nightly.parse_args([]).branch)
        with tempfile.TemporaryDirectory() as temporary:
            conf = Path(temporary) / "branches.conf"
            conf.write_text("# fix line first\n\nrelease/9.9.9\n  # indented comment\ndev\n", encoding="utf-8")
            self.assertEqual(nightly.read_branches(conf, None), ["release/9.9.9", "dev"])
        self.assertEqual(nightly.read_branches(HERE / "branches.conf", None)[-1], "dev")

    def test_pins_each_branch_to_the_fetched_commit(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = make_source(root)
            input_root = root / "input"
            input_root.mkdir()

            pins = nightly.pin_sources(str(source), ["release/0.2.6", "dev"], input_root)

            self.assertEqual(set(pins), {"release/0.2.6", "dev"})
            for branch, commit in pins.items():
                self.assertEqual(
                    git("--git-dir", str(input_root / "source.git"), "rev-parse",
                        f"refs/heads/{branch}"),
                    commit,
                )
            metadata = json.loads((input_root / "branch-pins.json").read_text(encoding="utf-8"))
            self.assertEqual(metadata["branches"], pins)


class EngineStagingTests(unittest.TestCase):
    def test_preserves_runtime_map_artifacts_but_not_disposable_engine_data(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            entries = (
                "engine/data/pack/.cache/maps-server.zip",
                "engine/.cache/unrelated",
                "engine/node_modules/package",
                "engine/db.sqlite",
                "engine/data/players/account",
                "runtime/pids/engine.pid",
            )
            for relative in entries:
                path = source / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(relative, encoding="utf-8")
            destination = root / "staged"

            nightly.copy_tree(source, destination, kind="engine")

            self.assertEqual((destination / entries[0]).read_text(encoding="utf-8"), entries[0])
            for relative in entries[1:]:
                self.assertFalse((destination / relative).exists(), relative)

    def test_engine_staging_skips_stale_git_head_and_writes_resolved_commits(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            for part in ("engine", "content"):
                (source / part).mkdir(parents=True)
                (source / part / ".git-head").write_text("0" * 40 + "\n", encoding="utf-8")
                (source / part / "marker").write_text(part, encoding="utf-8")
            destination = root / "staged"

            nightly.copy_tree(source, destination, kind="engine")

            self.assertFalse((destination / "engine/.git-head").exists())
            self.assertFalse((destination / "content/.git-head").exists())

            from mac_guest_lib.orchestrator_staging import _write_staged_engine_heads

            commits = {"engine": "a" * 40, "content": "b" * 40}
            _write_staged_engine_heads(destination, commits)
            self.assertEqual((destination / "engine/.git-head").read_text(encoding="utf-8"), "a" * 40 + "\n")
            self.assertEqual((destination / "content/.git-head").read_text(encoding="utf-8"), "b" * 40 + "\n")


class GuestBootstrapTests(unittest.TestCase):
    def test_bootstrap_copies_staged_submodule_mirrors_into_guest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            input_root = root / "input"
            input_root.mkdir()
            for engine in ("engine-a", "engine-q"):
                lock = input_root / engine / "engine/package-lock.json"
                lock.parent.mkdir(parents=True)
                lock.write_text("{}\n", encoding="utf-8")
            engine_274_lock = input_root / "game-data-274-engine/package-lock.json"
            engine_274_lock.parent.mkdir(parents=True)
            engine_274_lock.write_text("{}\n", encoding="utf-8")
            mirror = input_root / "submodules/vendor-fr-client-rust.git"
            mirror.mkdir(parents=True)
            (mirror / "HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
            (input_root / "nav-snapshot").mkdir()
            isohome = input_root / "isohome"
            isohome.write_text("#!/bin/sh\nexec \"$@\"\n", encoding="utf-8")
            isohome.chmod(0o555)
            guest_root = root / "guest/nightly"
            guest_home = root / "guest"
            python = root / "python"
            cargo_home = root / "cargo"
            rustup_home = root / "rustup"
            node_bin = root / "node/bin"

            npm_install_dirs = []
            def successful_command(args, **kwargs):
                if args[-2:] == ["ci", "--ignore-scripts"]:
                    engine_dir = Path(kwargs["cwd"])
                    npm_install_dirs.append(engine_dir)
                    tsx = engine_dir / "node_modules/.bin/tsx"
                    tsx.parent.mkdir(parents=True, exist_ok=True)
                    tsx.write_text("#!/bin/sh\n", encoding="utf-8")
                    tsx.chmod(0o755)
                return subprocess.CompletedProcess(args, 0, stdout="tool version\n", stderr="")

            with mock.patch.object(nightly.platform, "system", return_value="Darwin"), \
                    mock.patch.object(nightly.platform, "machine", return_value="arm64"), \
                    mock.patch.object(nightly, "install_python", return_value=python), \
                    mock.patch.object(nightly, "install_node", return_value=(node_bin, "26.12.1")), \
                    mock.patch.object(nightly, "install_rust", return_value=(cargo_home, rustup_home)), \
                    mock.patch.object(nightly, "run_command", side_effect=successful_command), \
                    contextlib.redirect_stdout(io.StringIO()):
                tools = nightly.guest_bootstrap(input_root, guest_root, guest_home)

            self.assertEqual(tools["node_version"], "26.12.1")
            guest_isohome = guest_home / "toolchains/bin/isohome"
            self.assertEqual(tools["isohome"], str(guest_isohome))
            self.assertEqual(guest_isohome.read_text(encoding="utf-8"), "#!/bin/sh\nexec \"$@\"\n")
            self.assertEqual(guest_isohome.stat().st_mode & 0o777, 0o555)
            self.assertEqual(
                (guest_root / "mirror/vendor-fr-client-rust.git/HEAD").read_text(encoding="utf-8"),
                "ref: refs/heads/main\n",
            )
            self.assertTrue((guest_root / "engine-pristine/engine/package-lock.json").is_file())
            self.assertTrue((guest_root / "engine-q-pristine/engine/package-lock.json").is_file())
            self.assertTrue((guest_root / "nav-snapshot").is_dir())
            self.assertTrue((guest_root / "engine-pristine/engine/node_modules/.bin/tsx").is_file())
            self.assertEqual(
                set(npm_install_dirs),
                {
                    guest_root / "engine-pristine/engine",
                    guest_root / "engine-q-pristine/engine",
                    guest_root / "game-data-274-engine",
                },
            )

    def test_private_guest_copy_is_writable_but_shared_input_stays_readonly(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "input/engine"
            source.mkdir(parents=True)
            (source / "package-lock.json").write_text("{}\n", encoding="utf-8")
            executable = source / "start.sh"
            executable.write_text("#!/bin/sh\n", encoding="utf-8")
            executable.chmod(0o755)
            outside = root / "outside"
            outside.write_text("outside\n", encoding="utf-8")
            outside.chmod(0o444)
            (source / "link").symlink_to(outside)
            nightly.make_readonly(source)
            destination = root / "guest/engine"

            nightly.copy_guest_input(source, destination)

            (destination / "node_modules").mkdir()
            (destination / "package-lock.json").write_text("changed\n", encoding="utf-8")
            self.assertEqual((source / "package-lock.json").read_text(encoding="utf-8"), "{}\n")
            self.assertEqual(source.stat().st_mode & 0o200, 0)
            self.assertEqual((source / "package-lock.json").stat().st_mode & 0o200, 0)
            self.assertEqual(outside.stat().st_mode & 0o200, 0)
            self.assertTrue((destination / "link").is_symlink())
            self.assertTrue((destination / "start.sh").stat().st_mode & 0o100)


class RunArchiveTests(unittest.TestCase):
    def make_run(self, root: Path, name: str) -> Path:
        run = root / name
        run.mkdir(parents=True)
        (run / "summary.json").write_text('{"result":"PASS"}\n', encoding="utf-8")
        nested = run / "nested"
        nested.mkdir()
        (nested / "SHA256SUMS").write_text("nested file\n", encoding="utf-8")
        nightly.write_sha256sums(run)
        # The source runner writes its completion marker after its manifest.
        (run / "DONE").write_text("completed\n", encoding="utf-8")
        return run

    def test_export_and_publish_checksums_and_preserves_existing_runs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            guest_runs = root / "guest-runs"
            guest_runs.mkdir()
            self.make_run(guest_runs, "2026-10-23-dev-abcdef123-mac")
            outbox = root / "share/results"
            outbox.mkdir(parents=True)
            runs = root / "NIGHTLY"
            free_bytes = 200 * nightly.GIB

            archives = nightly.export_run_archives(guest_runs, outbox)
            published = nightly.publish_archives(outbox, runs, lambda: free_bytes, 120 * nightly.GIB)
            repeated = nightly.publish_archives(outbox, runs, lambda: free_bytes, 120 * nightly.GIB)

            self.assertEqual(len(archives), 1)
            self.assertEqual([path.name for path in published], ["2026-10-23-dev-abcdef123-mac"])
            self.assertEqual([path.name for path in repeated], ["2026-10-23-dev-abcdef123-mac-r2"])
            for destination in published + repeated:
                nightly.verify_sha256sums(destination)
                self.assertEqual((destination / "DONE").read_text(encoding="utf-8"), "completed\n")

    def test_only_the_root_completion_marker_is_outside_source_manifest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            run = self.make_run(root, "run")
            nightly.verify_sha256sums(run)
            original = (run / "SHA256SUMS").read_text(encoding="utf-8")
            (run / "nested/DONE").write_text("unlisted data\n", encoding="utf-8")

            with self.assertRaisesRegex(nightly.NightlyError, "coverage mismatch"):
                nightly.verify_sha256sums(run)
            self.assertEqual((run / "SHA256SUMS").read_text(encoding="utf-8"), original)

    def test_publish_rejects_unlisted_or_changed_run_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            guest_runs = root / "guest-runs"
            guest_runs.mkdir()
            run = guest_runs / "2026-10-23-dev-abcdef123-mac"
            run.mkdir()
            (run / "summary.json").write_text("original\n", encoding="utf-8")
            nightly.write_sha256sums(run)
            (run / "summary.json").write_text("changed\n", encoding="utf-8")
            outbox = root / "share/results"
            outbox.mkdir(parents=True)
            nightly.export_run_archives(guest_runs, outbox)

            with self.assertRaises(nightly.NightlyError):
                nightly.publish_archives(outbox, root / "NIGHTLY", lambda: 200 * nightly.GIB,
                                         120 * nightly.GIB)
            self.assertFalse((root / "NIGHTLY/2026-10-23-dev-abcdef123-mac").exists())

    def test_publish_rejects_archive_traversal(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            outbox = root / "results"
            outbox.mkdir()
            archive = outbox / "evil.tar"
            with tarfile.open(archive, "w") as bundle:
                member = tarfile.TarInfo("../outside")
                member.size = 0
                bundle.addfile(member)

            with self.assertRaisesRegex(nightly.NightlyError, "unsafe archive member"):
                nightly.publish_archives(outbox, root / "NIGHTLY", lambda: 200 * nightly.GIB,
                                         120 * nightly.GIB)
            self.assertFalse((root / "outside").exists())


class TartStartTests(unittest.TestCase):
    def test_start_uses_the_sized_baked_base_clone(self):
        settings = SimpleNamespace(
            python="python3", vm_tool=Path("/tmp/mac_vm.py"), base="274bot-mac-base"
        )
        session = {
            "id": "nightly-test", "vm": "274bot-nightly-test", "ip": "192.0.2.10",
            "guest_home": "/Users/bot/headed/nightly-test", "share": "/tmp/nightly-test/share",
        }
        process = mock.Mock(returncode=0)
        module = mock.Mock()
        module.VM_PREFIX = "274bot-mac-"

        def load_session(session_id):
            session["id"] = session_id
            session["vm"] = module.VM_PREFIX + session_id
            return session

        module.load_session.side_effect = load_session

        def create_start_process(command, **_kwargs):
            session_id = command[command.index("--session-id") + 1]
            load_session(session_id)
            process.communicate.return_value = (json.dumps(session), "")
            return process

        vm = nightly.TartVM(settings, lambda: 200 * nightly.GIB)

        with mock.patch.object(nightly.subprocess, "Popen", side_effect=create_start_process) as popen, \
                mock.patch.object(nightly, "load_vm_module", return_value=module):
            observed = vm.start()

        command = popen.call_args.args[0]
        self.assertEqual(observed, session)
        self.assertEqual(command[command.index("--cpu") + 1], "8")
        self.assertEqual(command[command.index("--memory") + 1], "16384")
        self.assertEqual(command[command.index("--disk-size") + 1], "160")
        self.assertEqual(command[command.index("--base") + 1], "274bot-mac-base")
        self.assertIn("--skip-tcc-bootstrap", command)

        interrupted = mock.Mock(returncode=None, pid=32145)
        interrupted.poll.return_value = None
        interrupted.wait.return_value = 0
        interrupted.communicate.side_effect = SystemExit(143)
        interrupted_vm = nightly.TartVM(settings, lambda: 200 * nightly.GIB)
        with mock.patch.object(nightly.subprocess, "Popen", return_value=interrupted) as popen, \
                mock.patch.object(nightly, "load_vm_module", return_value=module):
            with self.assertRaises(SystemExit):
                interrupted_vm.start()

        session_id = interrupted_vm.session_id
        with self.subTest("start process and clone name are recorded"):
            self.assertTrue(session_id)
            self.assertEqual(
                getattr(interrupted_vm, "vm_name", None),
                "274bot-mac-" + str(session_id),
            )
            self.assertIs(getattr(interrupted_vm, "start_process", None), interrupted)
        with self.subTest("owned start process is terminated"):
            terminate_start = getattr(interrupted_vm, "terminate_start", None)
            self.assertTrue(callable(terminate_start))
            if callable(terminate_start):
                with mock.patch.object(nightly.os, "killpg") as kill_group:
                    self.assertTrue(terminate_start())
                kill_group.assert_called_once_with(interrupted.pid, nightly.signal.SIGTERM)
                interrupted.wait.assert_called_once_with(timeout=15)
        with self.subTest("recorded clone is stopped after interrupted start"):
            with mock.patch.object(
                    nightly, "run_command",
                    return_value=subprocess.CompletedProcess([], 0, "", "")) as run_command:
                interrupted_vm.stop()
            self.assertIn(str(session_id), run_command.call_args.args[0])
        self.assertTrue(popen.call_args.kwargs["start_new_session"])
        start_command = popen.call_args.args[0]
        self.assertEqual(start_command[start_command.index("--session-id") + 1], str(session_id))

    def test_start_child_receives_sigterm_with_default_signal_mask(self):
        with tempfile.TemporaryDirectory() as temporary:
            helper = Path(temporary) / "fake-mac-vm.py"
            helper.write_text(
                "VM_PREFIX = '274bot-mac-'\n"
                "import time\n"
                "if __name__ == '__main__':\n"
                "    while True:\n"
                "        time.sleep(1)\n",
                encoding="utf-8",
            )
            settings = SimpleNamespace(
                python=sys.executable, vm_tool=helper, base="test-base"
            )
            vm = nightly.TartVM(settings, lambda: 200 * nightly.GIB)
            child_ready = threading.Event()
            children = []
            original_popen = subprocess.Popen

            def spawn(*args, **kwargs):
                child = original_popen(*args, **kwargs)
                children.append(child)
                child_ready.set()
                return child

            errors = []

            def start():
                try:
                    vm.start()
                except BaseException as error:
                    errors.append(error)

            worker = threading.Thread(target=start)
            try:
                with mock.patch.object(nightly.subprocess, "Popen", side_effect=spawn):
                    worker.start()
                    self.assertTrue(child_ready.wait(timeout=5))
                    deadline = time.monotonic() + 5
                    while vm.start_process is None and time.monotonic() < deadline:
                        time.sleep(0.01)
                    process = vm.start_process
                    self.assertIsNotNone(process)
                    started = time.monotonic()
                    self.assertTrue(vm.terminate_start())
                    elapsed = time.monotonic() - started
                worker.join(timeout=5)
                self.assertFalse(worker.is_alive())
                self.assertLess(elapsed, 5)
                self.assertEqual(process.returncode, -signal.SIGTERM)
                self.assertIsInstance(errors[0], nightly.NightlyError)
            finally:
                if vm.start_process is not None:
                    vm.terminate_start()
                elif children and children[0].poll() is None:
                    os.killpg(children[0].pid, signal.SIGKILL)
                    children[0].wait(timeout=5)
                worker.join(timeout=20)

    def test_quiet_lock_check_stops_start_wait(self):
        settings = SimpleNamespace(
            python="python3", vm_tool=Path("/tmp/mac_vm.py"), base="test-base"
        )
        module = SimpleNamespace(VM_PREFIX="274bot-mac-", load_session=mock.Mock())
        process = mock.Mock(returncode=None, pid=32146)
        process.communicate.side_effect = subprocess.TimeoutExpired(["python3"], 5)
        vm = nightly.TartVM(settings, lambda: 200 * nightly.GIB)
        quiet_lock_check = mock.Mock(return_value=True)

        with mock.patch.object(nightly, "load_vm_module", return_value=module), \
                mock.patch.object(nightly.subprocess, "Popen", return_value=process), \
                mock.patch.object(nightly.os, "killpg") as kill_group:
            self.assertIsNone(vm.start(quiet_lock_check))

        quiet_lock_check.assert_called_once_with()
        kill_group.assert_called_once_with(process.pid, signal.SIGTERM)
        process.wait.assert_called_once_with(timeout=15)
        module.load_session.assert_not_called()
        self.assertIsNone(vm.start_process)
        self.assertIsNotNone(vm.session_id)


class TartSupervisorTests(unittest.TestCase):
    def test_retains_fast_failure_log_outside_the_disposable_guest(self):
        vm = nightly.TartVM(SimpleNamespace(), lambda: 200 * nightly.GIB)
        vm.session = {"guest_home": "/Users/bot/headed/nightly-test"}
        vm.supervisor_path = Path("/tmp/supervisor.sh")
        guest = mock.Mock(side_effect=["", "__DONE__1\nsetup failed\n"])
        output = io.StringIO()

        with mock.patch.object(vm, "guest_sh", guest), contextlib.redirect_stdout(output):
            code = vm.run_supervised(["/usr/bin/python3", "bootstrap.py"], "bootstrap",
                                     lambda: False)

        self.assertEqual(code, 1)
        self.assertIn("setup failed", output.getvalue())
        shared_log = nightly.shell_quote(f"{nightly.GUEST_SHARE}/logs/bootstrap.log")
        self.assertIn(shared_log, guest.call_args_list[0].args[0])
        self.assertIn(shared_log, guest.call_args_list[1].args[0])
        self.assertIsNone(vm.active_pid_file)
        self.assertIsNone(vm.active_status_file)


class FakeVM:
    def __init__(
        self, settings, _disk_check, *, fail_start=False, quiet_during_start=False,
        quiet_after_start=False
    ):
        self.settings = settings
        self.fail_start = fail_start
        self.quiet_during_start = quiet_during_start
        self.quiet_after_start = quiet_after_start
        self.session = None
        self.session_id = None
        self.supervisor_path = None
        self.staged_isohome = None
        self.staged_isohome_mode = None
        self.run_calls = []
        self.stop_calls = 0
        self.start_calls = 0

    def start(self, quiet_lock_check=None):
        self.start_calls += 1
        self.session_id = "nightly-test"
        if self.fail_start:
            raise nightly.NightlyError("simulated start failure after clone creation")
        if self.quiet_during_start:
            self.settings.quiet_lock.touch()
            if quiet_lock_check is not None and quiet_lock_check():
                return
        session_dir = self.settings.root.parent / "sessions" / self.session_id
        share = session_dir / "share"
        share.mkdir(parents=True, exist_ok=True)
        guest_home = self.settings.root.parent / "guest-home"
        guest_home.mkdir(parents=True, exist_ok=True)
        self.session = {
            "id": self.session_id, "vm": "fake-vm", "ip": "192.0.2.10",
            "guest_home": str(guest_home), "share": str(share),
        }
        if self.quiet_after_start:
            self.settings.quiet_lock.touch()

    def guest_sh(self, command, *, timeout=45):
        del timeout
        if command.startswith("cat "):
            return json.dumps({
                "python": "/usr/bin/python3", "cargo_home": "/tmp/cargo",
                "rustup_home": "/tmp/rustup", "node_bin": "/tmp/node/bin",
                "typescript_runner": "/tmp/engine/node_modules/.bin/tsx",
                "home": "/tmp/home", "tmp": "/tmp/nightly-tmp",
                "isohome": "/Users/bot/headed/nightly-test/toolchains/bin/isohome",
            })
        if "--export-runs" in command:
            guest_runs = Path(self.session["guest_home"]) / "nightly/runs"
            guest_runs.mkdir(parents=True, exist_ok=True)
            nightly.export_run_archives(guest_runs, Path(self.session["share"]) / "results")
        return ""

    def run_supervised(self, command, key, _progress):
        if key == "bootstrap":
            helper = Path(self.session["share"]) / "input/isohome"
            self.staged_isohome = helper.read_text(encoding="utf-8")
            self.staged_isohome_mode = helper.stat().st_mode & 0o777
            run = Path(self.session["guest_home"]) / "nightly/runs/2026-10-23-dev-abcdef123-mac"
            run.mkdir(parents=True, exist_ok=True)
            (run / "summary.json").write_text('{"result":"PASS"}\n', encoding="utf-8")
            nightly.write_sha256sums(run)
        self.run_calls.append((list(command), key))
        return 0

    def terminate_start(self):
        return True

    def terminate_active(self):
        return True

    def stop(self):
        self.stop_calls += 1
        self.session = None
        self.session_id = None


class NightlyOrchestrationTests(unittest.TestCase):
    def test_settings_require_the_scratch_root(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            values = {
                name: str(root / name)
                for name in nightly.Settings.REQUIRED
                if name != "NIGHTLY_MAC_DISK_ROOT"
            }
            with self.assertRaisesRegex(nightly.NightlyError, "NIGHTLY_MAC_DISK_ROOT"):
                nightly.Settings(values)

    def make_settings(self, root: Path, overrides=None):
        runner = root / "runner"
        (runner / "tools/nightly").mkdir(parents=True)
        for name in ("run_nightly.py", "nightly-mac-guest.py"):
            (runner / "tools/nightly" / name).write_text("# test runner\n", encoding="utf-8")
        (runner / "tools/nightly/branches.conf").write_text("release/0.2.6\ndev\n", encoding="utf-8")
        catalog = root / "catalog"
        catalog.mkdir()
        for engine, script in (("engine-a", "start-289.sh"), ("engine-q", "start-289q.sh")):
            (root / engine / "engine").mkdir(parents=True)
            (root / engine / "engine/package-lock.json").write_text("{}\n", encoding="utf-8")
            (root / engine / script).write_text("#!/bin/sh\n", encoding="utf-8")
        fixtures = root / "nightly-root/fixtures"
        fixtures.mkdir(parents=True)
        (fixtures / "inspect.fb").write_text("inspect fixture\n", encoding="utf-8")
        isohome = root / "isohome"
        isohome.write_text("#!/bin/sh\nexec \"$@\"\n", encoding="utf-8")
        isohome.chmod(0o755)
        vm_tool = root / "mac_vm.py"
        vm_tool.write_text("# fake helper\n", encoding="utf-8")
        source = make_source(root)
        disk_root = root / "disk"
        disk_root.mkdir()
        # Most controller scenarios isolate the guest protocol. The default
        # split plan is exercised explicitly in NightlyHostAndCutoffTests.
        values = {
            "NIGHTLY_MAC_ALL_IN_GUEST": "1",
            "NIGHTLY_MAC_RUNNER": str(runner),
            "NIGHTLY_MAC_ROOT": str(root / "nightly-root"),
            "NIGHTLY_MAC_RUNS": str(root / "NIGHTLY"),
            "NIGHTLY_MAC_CATALOG": str(catalog),
            "NIGHTLY_MAC_ENGINE_A": str(root / "engine-a"),
            "NIGHTLY_MAC_ENGINE_Q": str(root / "engine-q"),
            "NIGHTLY_MAC_QUIET_LOCK": str(root / "MAC-QUIET.lock"),
            "NIGHTLY_MAC_ISOHOME": str(isohome),
            "NIGHTLY_MAC_PYTHON": sys.executable,
            "NIGHTLY_MAC_VM_TOOL": str(vm_tool),
            "NIGHTLY_MAC_SOURCE_REPO": str(source),
            "NIGHTLY_MAC_DISK_ROOT": str(disk_root),
        }
        values.update(overrides or {})
        # The controller scenarios isolate the guest protocol, so the
        # production 120 GiB floor must not make them depend on the host
        # machine's free disk. Explicit archive floor checks remain in
        # RunArchiveTests.
        with mock.patch.object(nightly, "MIN_FREE_GIB", 0):
            return nightly.Settings(values)

    def make_archived_run(self, settings, branch: str, job: str, commit: str, suffix=None) -> Path:
        suffix = suffix or ("-mac" if job == "main" else "-mac-quest")
        name = f"2026-11-18-{nightly.branch_slug(branch)}-{commit[:9]}{suffix}"
        run = settings.runs / name
        run.mkdir(parents=True)
        summary = {"branch": branch, "job": job, "commit_full": commit}
        (run / "summary.json").write_text(json.dumps(summary) + "\n", encoding="utf-8")
        cells = run / "cells"
        cells.mkdir()
        (cells / "old-result.txt").write_text("prior cell output\n", encoding="utf-8")
        nightly.write_sha256sums(run)
        (run / "DONE").write_text("completed\n", encoding="utf-8")
        return run

    def test_stages_readonly_lab_inputs_and_an_independent_frozen_worktree(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            patched = root / "patched"
            (patched / "src").mkdir(parents=True)
            (patched / "src/app.ts").touch()
            (patched / "data/pack/.cache").mkdir(parents=True)
            (patched / "data/pack/.cache/maps").write_bytes(b"maps")
            (patched / "data/players").mkdir()
            (patched / "data/players/alice").touch()
            settings = self.make_settings(root, {"NIGHTLY_MAC_ENGINE_Q": "", "NIGHTLY_LOCKSTEP": "1",
                                                 "NIGHTLY_LOCKSTEP_ENGINE": str(patched)})
            settings.nav_snapshot = root / "decoded"
            snapshot = settings.nav_snapshot / "37214163f1e6ceca/versionlist"
            snapshot.parent.mkdir(parents=True)
            snapshot.write_bytes(b"decoded versionlist")
            settings.nav_fixture = root / "reference.navpack"
            settings.nav_fixture.write_bytes(b"pack")
            settings.nav_fixture.with_suffix(".navflags").write_bytes(b"flags")
            settings.multiway_csv = root / "multiway.csv"
            settings.multiway_csv.write_text("1,2,3,4\n", encoding="utf-8")
            settings.catalogs_root = root / "frozen-catalogs"
            settings.catalogs_root.mkdir()
            (settings.catalogs_root / "fixture.json").write_text("{}\n", encoding="utf-8")
            settings.frozen_catalog = root / "frozen-worktree"
            git("-C", settings.source_repo, "worktree", "add", "--detach",
                str(settings.frozen_catalog), "HEAD")
            frozen_head = git("-C", str(settings.frozen_catalog), "rev-parse", "HEAD")
            settings.validate()

            share = root / "share"
            share.mkdir()
            vm = FakeVM(settings, lambda: 1000)
            vm.session = {"id": "fixtures", "share": str(share), "guest_home": "/guest"}
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            try:
                with mock.patch.object(controller, "check_disk", return_value=1000):
                    controller.stage_inputs()
                staged = controller.input_root
                for relative, expected in (
                    ("nav-snapshot/37214163f1e6ceca/versionlist", b"decoded versionlist"),
                    ("lockstep-engine/data/pack/.cache/maps", b"maps"),
                    ("fixtures/nav-fixture.navpack", b"pack"),
                    ("fixtures/nav-fixture.navflags", b"flags"),
                    ("multiway.csv", b"1,2,3,4\n"),
                    ("catalogs/fixture.json", b"{}\n"),
                ):
                    path = staged / relative
                    self.assertEqual(path.read_bytes(), expected)
                    self.assertEqual(path.stat().st_mode & 0o222, 0)
                frozen = staged / "frozen-catalog"
                self.assertTrue((frozen / ".git").is_dir())
                self.assertEqual(git("-C", str(frozen), "rev-parse", "HEAD"), frozen_head)
                self.assertFalse((frozen / ".git/objects/info/alternates").exists())
                self.assertEqual((frozen / ".git/HEAD").stat().st_mode & 0o222, 0)
                tools = dict.fromkeys(
                    ("home", "tmp", "node_bin", "cargo_home", "rustup_home", "isohome",
                     "python", "typescript_runner"), "/guest/tool"
                )
                environment = controller.job_environment("dev", "main", tools)
                for key, relative in (
                    ("NIGHTLY_FROZEN_CATALOG", "frozen-catalog"),
                    ("NIGHTLY_CATALOGS_ROOT", "catalogs"),
                    ("NIGHTLY_MULTIWAY_CSV", "multiway.csv"),
                    ("NIGHTLY_NAV_FIXTURE", "fixtures/nav-fixture.navpack"),
                ):
                    self.assertEqual(environment[key], f"{nightly.GUEST_SHARE}/input/{relative}")
                self.assertEqual(environment["NIGHTLY_NAV_SNAPSHOT"], "/guest/nightly/nav-snapshot")
                self.assertEqual(snapshot.stat().st_mode & 0o200, 0o200)
                self.assertEqual(environment["NIGHTLY_PARALLEL"], "6")
                self.assertEqual(environment["NIGHTLY_PANEL_PARALLEL"], "3")
                self.assertEqual(environment["NIGHTLY_INCLUDE_QUESTS"], "1")
                self.assertFalse((staged / "engine-q").exists())
                self.assertFalse((staged / "lockstep-engine/data/players").exists())
                self.assertEqual(environment["NIGHTLY_LOCKSTEP_ENGINE"], "/guest/nightly/lockstep-engine")
                self.assertEqual(environment["NIGHTLY_LOCKSTEP"], "1")
            finally:
                nightly.make_writable_and_remove(share / "input")
                nightly.make_writable_and_remove(share / "control")

    def test_guest_jobs_receive_engine_and_content_commits_for_each_layout(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(root, {"NIGHTLY_MAC_JOBS": "main,quest", "NIGHTLY_INCLUDE_QUESTS": "0"})

            def commit_repository(path: Path) -> str:
                path.mkdir(parents=True, exist_ok=True)
                git("init", "-q", str(path))
                (path / "source.txt").write_text(f"{path.name}\n", encoding="utf-8")
                return commit_all(path)

            quest_engine = commit_repository(settings.engine_q / "engine")
            quest_content = commit_repository(settings.engine_q / "content")
            # engine-a is one repository holding both trees, so neither tree is its own repository.
            (settings.engine_a / "content").mkdir()
            (settings.engine_a / "content/source.txt").write_text("content\n", encoding="utf-8")
            git("init", "-q", str(settings.engine_a))
            same_repository = commit_all(settings.engine_a)

            share = root / "share"
            share.mkdir()
            vm = FakeVM(settings, lambda: 1000)
            vm.session = {"id": "commits", "share": str(share), "guest_home": "/guest"}
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            try:
                with mock.patch.object(controller, "check_disk", return_value=1000):
                    controller.stage_inputs()
                tools = dict.fromkeys(
                    ("home", "tmp", "node_bin", "cargo_home", "rustup_home", "isohome",
                     "python", "typescript_runner"), "/guest/tool"
                )
                with mock.patch.object(nightly, "runner_head", return_value="c" * 40):
                    main_environment = controller.job_environment("dev", "main", tools)
                    quest_environment = controller.job_environment("dev", "quest", tools)
                self.assertEqual(
                    json.loads(main_environment["NIGHTLY_ENGINE_COMMITS"]),
                    {"engine": same_repository, "content": same_repository,
                     "same_repository": True},
                )
                self.assertEqual(
                    json.loads(quest_environment["NIGHTLY_ENGINE_COMMITS"]),
                    {"engine": quest_engine, "content": quest_content},
                )
            finally:
                nightly.make_writable_and_remove(share / "input")
                nightly.make_writable_and_remove(share / "control")

    def test_engine_commits_name_one_repository_only_when_it_holds_both_trees(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            both = root / "both"
            (both / "engine").mkdir(parents=True)
            (both / "content").mkdir()
            (both / "engine/source.txt").write_text("engine\n", encoding="utf-8")
            (both / "content/source.txt").write_text("content\n", encoding="utf-8")
            git("init", "-q", str(both))
            head = commit_all(both)
            self.assertEqual(nightly.engine_commits(both),
                             {"engine": head, "content": head, "same_repository": True})

            # engine/ alone is not a tree pair: nothing is recorded.
            only_engine = root / "only-engine"
            (only_engine / "engine").mkdir(parents=True)
            (only_engine / "engine/source.txt").write_text("engine\n", encoding="utf-8")
            git("init", "-q", str(only_engine))
            commit_all(only_engine)
            self.assertIsNone(nightly.engine_commits(only_engine))

            # engine/ is its own repository but content/ is a plain directory: nothing is recorded.
            split = root / "split"
            (split / "engine").mkdir(parents=True)
            (split / "content").mkdir()
            (split / "engine/source.txt").write_text("engine\n", encoding="utf-8")
            git("init", "-q", str(split / "engine"))
            commit_all(split / "engine")
            self.assertIsNone(nightly.engine_commits(split))

    def test_missing_configured_inputs_complete_the_controller_with_named_reasons(self):
        for name in ("NIGHTLY_MAC_NAV_SNAPSHOT", "NIGHTLY_MAC_MULTIWAY_CSV",
                     "NIGHTLY_MAC_NAV_FIXTURE", "NIGHTLY_MAC_FROZEN_CATALOG",
                     "NIGHTLY_MAC_CATALOGS_ROOT"):
            with self.subTest(setting=name), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                missing = root / "missing"
                settings = self.make_settings(root, {name: str(missing)})
                vm = FakeVM(settings, lambda: 1000)
                controller = nightly.NightlyOrchestrator(
                    settings, ["dev"], vm_factory=lambda *_: vm
                )
                self.assertEqual(controller.run(), 0)
                self.assertEqual([key for _command, key in vm.run_calls],
                                 ["bootstrap", "dev-main"])
                for command, key in vm.run_calls[1:]:
                    environment = dict(item.split("=", 1) for item in command[1:] if "=" in item)
                    reason = environment["NIGHTLY_INPUT_UNAVAILABLE"]
                    self.assertIn(name, reason)
                    self.assertIn(str(missing), reason)
                self.assertEqual(vm.stop_calls, 1)
                self.assertFalse(settings.lock_dir.exists())
                self.assertTrue(list(settings.runs.glob("*/summary.json")))

    def test_missing_configured_nav_flags_reach_the_runner_as_unavailable(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            pack = root / "reference.navpack"
            pack.write_bytes(b"pack")
            settings = self.make_settings(root, {"NIGHTLY_MAC_NAV_FIXTURE": str(pack)})
            vm = FakeVM(settings, lambda: 1000)
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            self.assertEqual(controller.run(), 0)
            environment = dict(
                item.split("=", 1) for item in vm.run_calls[1][0][1:] if "=" in item
            )
            self.assertIn("NIGHTLY_MAC_NAV_FIXTURE flags",
                          environment["NIGHTLY_INPUT_UNAVAILABLE"])
            self.assertIn(str(pack.with_suffix(".navflags")),
                          environment["NIGHTLY_INPUT_UNAVAILABLE"])

    def test_controller_publishes_one_unavailable_summary_including_quests(self):
        import run_nightly as runner

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            missing = root / "missing-decoded-cache"
            settings = self.make_settings(root, {"NIGHTLY_MAC_NAV_SNAPSHOT": str(missing)})

            class VerdictVM(FakeVM):
                def run_supervised(vm, command, key, progress):
                    if key == "bootstrap":
                        return super().run_supervised(command, key, progress)
                    vm.run_calls.append((list(command), key))
                    environment = dict(item.split("=", 1) for item in command[1:] if "=" in item)
                    guest_root = Path(vm.session["guest_home"]) / "nightly"
                    job = environment["NIGHTLY_JOB"]
                    patches = [
                        mock.patch.dict(os.environ, environment),
                        mock.patch.object(runner, "ROOT", guest_root),
                        mock.patch.object(runner, "RUNS_ROOT_OVERRIDE", None),
                        mock.patch.object(runner, "RUN_SUFFIX", environment["NIGHTLY_RUN_SUFFIX"]),
                        mock.patch.object(runner, "JOB", job),
                        mock.patch.object(runner, "STEPS", ["tui"]),
                        mock.patch.object(runner, "FRESH_TREES", False),
                        mock.patch.object(runner, "REQUIRE_CONSOLE", False),
                        mock.patch.object(runner, "ENGINE_MODE", "remote"),
                        mock.patch.object(runner, "CATALOG", settings.catalog),
                        mock.patch.object(runner, "update_tree",
                                          return_value=("a" * 40, "a" * 9)),
                        mock.patch.object(runner, "catalog_cells",
                                          return_value=["walk", "quester_path"]),
                        mock.patch.object(runner, "read_skips", return_value={}),
                        mock.patch.object(runner, "guard_disk", return_value=None),
                        mock.patch.object(runner, "note_quiet_lock", return_value=None),
                        mock.patch.object(runner, "check_rs2b0t_api_drift",
                                          return_value={"status": "unavailable", "reason": "test"}),
                        mock.patch.object(runner, "log"),
                    ]
                    with contextlib.ExitStack() as stack:
                        for patch in patches:
                            stack.enter_context(patch)
                        for name in ("build", "engine_start", "bootstrap_nav_snapshot", "run_cells"):
                            stack.enter_context(mock.patch.object(
                                runner, name, side_effect=AssertionError(f"unexpected {name}")))
                        runner.run_branch("dev", 1, None, None, latency_bands=[])
                    return 0

            vm = VerdictVM(settings, lambda: 1000)
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            self.assertEqual(controller.run(), 0)
            summaries = [
                (path.parent, json.loads(path.read_text(encoding="utf-8")))
                for path in settings.runs.glob("*/summary.json")
            ]
            summaries = [(run, summary) for run, summary in summaries if "job" in summary]
            self.assertEqual([summary["job"] for _run, summary in summaries], ["main"])
            for run, summary in summaries:
                self.assertIn("NIGHTLY_MAC_NAV_SNAPSHOT", summary["unavailable"])
                self.assertIn(str(missing), summary["unavailable"])
                self.assertEqual([row["cell"] for row in summary["cells"]], ["walk", "quester_path"])
                for row in summary["cells"]:
                    self.assertEqual(row["result"], "UNAVAILABLE")
                    verdict = json.loads((run / "cells" / row["cell"] / "result.json").read_text())
                    self.assertEqual(verdict["reason"], summary["unavailable"])
                self.assertTrue((run / "DONE").is_file())
            self.assertEqual(vm.stop_calls, 1)
            self.assertFalse(settings.lock_dir.exists())

    def test_manual_cell_selection_reaches_the_guest_runner(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary), {
                "NIGHTLY_MAC_JOBS": "main", "NIGHTLY_MAC_STEPS": "tui",
                "NIGHTLY_MAC_CELLS": "walk,inventory",
            })
            vm = FakeVM(settings, lambda: 1000)
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            self.assertEqual(controller.run(), 0)
            self.assertEqual(vm.run_calls[1][0][-2:], ["--cells", "walk,inventory"])


    def test_stages_purged_data_and_configured_274_inputs_into_the_guest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(root)
            settings.purged_data.mkdir()
            (settings.purged_data / "manifest.tsv").write_text("manifest\n", encoding="utf-8")
            (settings.purged_data / "README.md").write_text("instructions\n", encoding="utf-8")
            (settings.purged_data / "commit.tar").write_bytes(b"archive")
            settings.game_data_274_engine = root / "game-data-274-engine"
            settings.game_data_274_content = root / "game-data-274-content"
            settings.game_data_274_engine.mkdir()
            settings.game_data_274_content.mkdir()
            (settings.game_data_274_engine / "engine-input").write_text("engine\n", encoding="utf-8")
            (settings.game_data_274_engine / "package-lock.json").write_text(
                "{}\n", encoding="utf-8"
            )
            (settings.game_data_274_content / "content-input").write_text("content\n", encoding="utf-8")

            share = root / "session/share"
            share.mkdir(parents=True)
            guest_home = root / "guest-home"
            guest_home.mkdir()
            vm = FakeVM(settings, lambda: 1000)
            vm.session = {
                "id": "stage-test", "vm": "fake-vm", "ip": "192.0.2.10",
                "guest_home": str(guest_home), "share": str(share),
            }
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            with mock.patch.object(nightly, "make_readonly"), mock.patch.object(
                controller, "check_disk", return_value=1000
            ):
                controller.stage_inputs()

            staged = controller.input_root
            self.assertEqual(
                (staged / "purged-data/manifest.tsv").read_text(encoding="utf-8"),
                "manifest\n",
            )
            self.assertEqual((staged / "purged-data/commit.tar").read_bytes(), b"archive")
            self.assertEqual(
                (staged / "game-data-274-engine/engine-input").read_text(encoding="utf-8"),
                "engine\n",
            )
            tools = {
                "home": str(root / "home"), "tmp": str(root / "tmp"),
                "node_bin": str(root / "node/bin"), "cargo_home": str(root / "cargo"),
                "rustup_home": str(root / "rustup"), "isohome": str(root / "isohome"),
                "python": str(root / "python"),
                "typescript_runner": str(root / "engine-pristine/engine/node_modules/.bin/tsx"),
            }
            environment = controller.job_environment("dev", "main", tools)
            guest_root = guest_home / "nightly"
            self.assertEqual(environment["NIGHTLY_PURGED_DATA_DIR"],
                             str(guest_root / "purged-data"))
            self.assertEqual(environment["NIGHTLY_GAME_DATA_274_ENGINE"],
                             str(guest_root / "game-data-274-engine"))
            self.assertEqual(environment["NIGHTLY_GAME_DATA_274_CONTENT"],
                             str(guest_root / "game-data-274-content"))
            self.assertEqual(environment["BUN_EXECUTABLE"], tools["typescript_runner"])

            def fake_command(args, **kwargs):
                if args[-2:] == ["ci", "--ignore-scripts"]:
                    engine_dir = Path(kwargs["cwd"])
                    tsx = engine_dir / "node_modules/.bin/tsx"
                    tsx.parent.mkdir(parents=True, exist_ok=True)
                    tsx.write_text("#!/bin/sh\n", encoding="utf-8")
                    tsx.chmod(0o755)
                return subprocess.CompletedProcess(args, 0, stdout="ok\n", stderr="")

            with contextlib.ExitStack() as stack:
                stack.enter_context(
                    mock.patch.object(nightly.platform, "system", return_value="Darwin")
                )
                stack.enter_context(
                    mock.patch.object(nightly.platform, "machine", return_value="arm64")
                )
                stack.enter_context(
                    mock.patch.object(nightly, "install_python", return_value=root / "python")
                )
                stack.enter_context(
                    mock.patch.object(
                        nightly, "install_node", return_value=(root / "node/bin", "v24")
                    )
                )
                stack.enter_context(
                    mock.patch.object(
                        nightly, "install_rust",
                        return_value=(root / "cargo", root / "rustup"),
                    )
                )
                stack.enter_context(
                    mock.patch.object(nightly, "run_command", side_effect=fake_command)
                )
                nightly.guest_bootstrap(staged, guest_root, guest_home)

            self.assertEqual(
                (guest_root / "purged-data/manifest.tsv").read_text(encoding="utf-8"),
                "manifest\n",
            )
            self.assertEqual(
                (guest_root / "game-data-274-engine/engine-input").read_text(encoding="utf-8"),
                "engine\n",
            )
            self.assertEqual(
                (guest_root / "game-data-274-content/content-input").read_text(
                    encoding="utf-8"
                ),
                "content\n",
            )


    def test_previous_run_candidates_include_split_gui_suffixes_and_reruns(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(root, {"NIGHTLY_MAC_JOBS": "main,quest", "NIGHTLY_INCLUDE_QUESTS": "0"})
            commit = nightly.git([
                "-C", str(settings.source_repo), "rev-parse", "dev"
            ]).stdout.strip()
            cases = (
                ("main", "-mac-gui"),
                ("main", "-mac-gui-r2"),
                ("quest", "-mac-quest-gui"),
                ("quest", "-mac-quest-gui-r2"),
            )
            expected = {
                self.make_archived_run(settings, "dev", job, commit, suffix=suffix).name
                for job, suffix in cases
            }
            controller = nightly.NightlyOrchestrator(settings, ["dev"])
            controller.pins = {"dev": commit}

            candidates = controller.previous_run_candidates()

            self.assertEqual({path.name for path, _summary in candidates}, expected)
            self.assertEqual(
                {summary["job"] for _path, summary in candidates}, {"main", "quest"}
            )

    def test_stages_only_matching_prior_summaries_for_guest_matching(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(root, {"NIGHTLY_MAC_JOBS": "main,quest", "NIGHTLY_INCLUDE_QUESTS": "0"})
            commit = nightly.git([
                "-C", str(settings.source_repo), "rev-parse", "dev"
            ]).stdout.strip()
            main_run = self.make_archived_run(settings, "dev", "main", commit)
            quest_run = self.make_archived_run(settings, "dev", "quest", commit)
            self.make_archived_run(settings, "release/0.2.6", "main", commit)

            share = root / "session/share"
            share.mkdir(parents=True)
            guest_home = root / "guest-home"
            guest_home.mkdir()
            vm = FakeVM(settings, lambda: 1000)
            vm.session = {
                "id": "stage-prior-runs", "vm": "fake-vm", "ip": "192.0.2.10",
                "guest_home": str(guest_home), "share": str(share),
            }
            update_info = {
                "status": "updated", "from": "a" * 40, "to": "b" * 40,
                "detail": "self-update completed",
            }
            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=lambda *_: vm, self_update_info=update_info
            )
            readonly_paths = []
            with mock.patch.object(
                nightly, "make_readonly", side_effect=lambda path: readonly_paths.append(Path(path))
            ), mock.patch.object(controller, "check_disk", return_value=1000):
                controller.stage_inputs()

            staged = controller.previous_runs_root
            self.assertIsNotNone(staged)
            self.assertEqual(
                sorted(path.name for path in staged.iterdir()),
                sorted((main_run.name, quest_run.name)),
            )
            for source in (main_run, quest_run):
                summary_only = staged / source.name
                self.assertEqual(
                    {path.name for path in summary_only.iterdir()}, {"DONE", "summary.json"}
                )
                self.assertEqual(
                    (summary_only / "summary.json").read_text(encoding="utf-8"),
                    (source / "summary.json").read_text(encoding="utf-8"),
                )
                self.assertFalse((summary_only / "cells").exists())
                self.assertFalse((summary_only / "SHA256SUMS").exists())
            self.assertIn(staged, readonly_paths)

            tools = {
                "home": str(root / "home"), "tmp": str(root / "tmp"),
                "node_bin": str(root / "node/bin"), "cargo_home": str(root / "cargo"),
                "rustup_home": str(root / "rustup"), "isohome": str(root / "isohome"),
                "python": str(root / "python"),
                "typescript_runner": str(root / "engine-pristine/engine/node_modules/.bin/tsx"),
            }
            with mock.patch.object(nightly, "runner_head", return_value="c" * 40), mock.patch.dict(
                os.environ, {"NIGHTLY_RERUN_UNCHANGED": "1"}
            ):
                environment = controller.job_environment("dev", "main", tools)
            self.assertEqual(environment["NIGHTLY_RERUN_UNCHANGED"], "1")
            self.assertEqual(environment["NIGHTLY_RUNNER_COMMIT"], "c" * 40)
            self.assertEqual(json.loads(environment["NIGHTLY_SELF_UPDATE_INFO"]), update_info)
            self.assertEqual(environment["NIGHTLY_SELF_UPDATE"], "0")
            self.assertEqual(
                environment["NIGHTLY_PREVIOUS_RUNS_ROOT"],
                f"{nightly.GUEST_SHARE}/input/previous-runs",
            )

    def test_unreadable_mac_run_archive_fails_open(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(root)
            share = root / "session/share"
            share.mkdir(parents=True)
            guest_home = root / "guest-home"
            guest_home.mkdir()
            vm = FakeVM(settings, lambda: 1000)
            vm.session = {
                "id": "stage-prior-runs-unreadable", "vm": "fake-vm", "ip": "192.0.2.10",
                "guest_home": str(guest_home), "share": str(share),
            }
            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=lambda *_: vm)
            with mock.patch.object(
                controller, "previous_run_candidates", side_effect=PermissionError("unreadable")
            ), mock.patch.object(nightly, "make_readonly"), mock.patch.object(
                controller, "check_disk", return_value=1000
            ):
                controller.stage_inputs()

            self.assertIsNone(controller.previous_runs_root)
            tools = {
                "home": str(root / "home"), "tmp": str(root / "tmp"),
                "node_bin": str(root / "node/bin"), "cargo_home": str(root / "cargo"),
                "rustup_home": str(root / "rustup"), "isohome": str(root / "isohome"),
                "python": str(root / "python"),
                "typescript_runner": str(root / "engine-pristine/engine/node_modules/.bin/tsx"),
            }
            environment = controller.job_environment("dev", "main", tools)
            self.assertNotIn("NIGHTLY_PREVIOUS_RUNS_ROOT", environment)

    def test_manual_overrides_run_only_the_main_build_lane(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(
                Path(temporary),
                {
                    "NIGHTLY_MAC_JOBS": "main",
                    "NIGHTLY_MAC_STEPS": "lanes",
                    "NIGHTLY_MAC_LANES": "build",
                    "NIGHTLY_MAC_ALL_IN_GUEST": "1",
                },
            )
            created = []

            def vm_factory(*args):
                vm = FakeVM(*args)
                created.append(vm)
                return vm

            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=vm_factory)
            self.assertEqual(controller.run(), 0)
            vm = created[0]

            self.assertEqual([key for _command, key in vm.run_calls], ["bootstrap", "dev-main"])
            command = vm.run_calls[1][0]
            self.assertEqual(command[-2:], ["--lanes", "build"])
            environment = {
                item.split("=", 1)[0]: item.split("=", 1)[1]
                for item in command[1:]
                if "=" in item and item.split("=", 1)[0].startswith("NIGHTLY_")
            }
            self.assertEqual(environment["NIGHTLY_STEPS"], "lanes")
            self.assertTrue(environment["NIGHTLY_NAV_FIXTURE"].endswith(
                "274bot-289-v19.navpack"
            ))

    def test_explicit_split_runs_main_and_quest_for_each_branch_then_stops_and_publishes(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary), {"NIGHTLY_MAC_JOBS": "main,quest",
                                                            "NIGHTLY_INCLUDE_QUESTS": "0"})
            created = []

            def vm_factory(*args):
                vm = FakeVM(*args)
                created.append(vm)
                return vm

            controller = nightly.NightlyOrchestrator(
                settings, nightly.read_branches(settings.runner / "tools/nightly/branches.conf", None),
                vm_factory=vm_factory
            )
            self.assertEqual(controller.run(), 0)
            vm = created[0]

            self.assertEqual(vm.stop_calls, 1)
            self.assertEqual(vm.staged_isohome, "#!/bin/sh\nexec \"$@\"\n")
            self.assertEqual(vm.staged_isohome_mode, 0o555)
            self.assertEqual(len(vm.run_calls), 5)
            self.assertEqual(
                [key for _command, key in vm.run_calls],
                ["bootstrap", "release-0.2.6-main", "release-0.2.6-quest", "dev-main", "dev-quest"],
            )
            jobs = {key: command for command, key in vm.run_calls[1:]}
            job_env = {}
            for key, command in jobs.items():
                env = {arg.split("=", 1)[0]: arg.split("=", 1)[1]
                       for arg in command[1:] if "=" in arg and arg.split("=", 1)[0].startswith("NIGHTLY_")}
                job_env[key] = env
                expected_mode = "remote" if key.endswith("-main") else "local"
                self.assertEqual(env["NIGHTLY_ENGINE"], expected_mode)
                self.assertEqual(env["NIGHTLY_FRESH_TREES"], "1")
            self.assertIn("engine-pristine", job_env["release-0.2.6-main"]["NIGHTLY_ENGINE_PRISTINE"])
            self.assertTrue(job_env["release-0.2.6-main"]["NIGHTLY_ISOHOME"].endswith("/toolchains/bin/isohome"))
            self.assertIn("engine-q-pristine", job_env["release-0.2.6-quest"]["NIGHTLY_ENGINE_PRISTINE"])
            self.assertEqual(job_env["release-0.2.6-main"]["NIGHTLY_GAME_PORT"], "44594")
            self.assertEqual(job_env["release-0.2.6-main"]["NIGHTLY_HTTP_PORT"], "1080")
            self.assertEqual(job_env["release-0.2.6-quest"]["NIGHTLY_GAME_PORT"], "44694")
            self.assertEqual(job_env["release-0.2.6-quest"]["NIGHTLY_HTTP_PORT"], "1180")
            run = settings.runs / "2026-10-23-dev-abcdef123-mac"
            self.assertEqual((run / "summary.json").read_text(encoding="utf-8"), '{"result":"PASS"}\n')
            self.assertFalse(settings.lock_dir.exists())
            self.assertFalse(settings.status.exists())
            self.assertFalse((settings.root.parent / "sessions/nightly-test/share/input").exists())
            self.assertFalse((settings.root.parent / "sessions/nightly-test/share/results").exists())

            with self.subTest("deployment runner uses a stable path"):
                readme = (HERE / "README.md").read_text(encoding="utf-8")
                self.assertIn(
                    ': "${NIGHTLY_MAC_RUNNER:?set NIGHTLY_MAC_RUNNER in local lab.env}"',
                    readme,
                )
                self.assertIn("NIGHTLY_MAC_RUNNER=$NIGHTLY_MAC_RUNNER", readme)
                self.assertNotIn("worktrees/nightly-tart", readme)

            with self.subTest("quiet lock prevents guest start"):
                with tempfile.TemporaryDirectory() as quiet_temporary:
                    quiet_settings = self.make_settings(Path(quiet_temporary))
                    quiet_vms = []

                    def quiet_vm_factory(*args):
                        vm = FakeVM(*args)
                        quiet_vms.append(vm)
                        return vm

                    quiet_controller = nightly.NightlyOrchestrator(
                        quiet_settings, ["dev"], vm_factory=quiet_vm_factory
                    )
                    write_status = quiet_controller.write_status

                    def write_start_status_then_lock(state):
                        write_status(state)
                        if state == "starting":
                            quiet_settings.quiet_lock.touch()

                    quiet_controller.write_status = write_start_status_then_lock
                    output = io.StringIO()
                    with contextlib.redirect_stdout(output):
                        self.assertEqual(quiet_controller.run(), 0)
                    self.assertEqual(quiet_vms[0].start_calls, 0)
                    self.assertIn("skipped before nightly work", output.getvalue())

            with self.subTest("quiet lock prevents each cell batch"):
                with tempfile.TemporaryDirectory() as batch_temporary:
                    batch_settings = self.make_settings(Path(batch_temporary))
                    batch_vms = []

                    def batch_vm_factory(*args):
                        vm = FakeVM(*args)
                        batch_vms.append(vm)
                        return vm

                    batch_controller = nightly.NightlyOrchestrator(
                        batch_settings, ["dev"], vm_factory=batch_vm_factory
                    )
                    write_status = batch_controller.write_status

                    def write_running_status_then_lock(state):
                        write_status(state)
                        if state == "running":
                            batch_settings.quiet_lock.touch()

                    batch_controller.write_status = write_running_status_then_lock
                    output = io.StringIO()
                    with contextlib.redirect_stdout(output):
                        self.assertEqual(batch_controller.run(), 0)
                    self.assertEqual(
                        [key for _command, key in batch_vms[0].run_calls], ["bootstrap"]
                    )
                    self.assertIn("stop requested before cell batch", output.getvalue())

    def test_reclaims_stale_lock_from_dead_pid_and_refuses_live_pid(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary))
            settings.root.mkdir(parents=True, exist_ok=True)
            settings.runs.mkdir(parents=True, exist_ok=True)
            settings.lock_dir.mkdir()
            settings.status.write_text("pid=999999\nstate=running\n", encoding="utf-8")

            controller = nightly.NightlyOrchestrator(settings, ["dev"])
            with mock.patch("os.kill", side_effect=ProcessLookupError):
                self.assertTrue(controller.acquire_lock())
            self.assertTrue(settings.lock_dir.exists())
            self.assertIn(f"pid={os.getpid()}", settings.status.read_text(encoding="utf-8"))

            second = nightly.NightlyOrchestrator(settings, ["dev"])
            with mock.patch("os.kill", return_value=None):
                self.assertFalse(second.acquire_lock())

            settings.status.unlink(missing_ok=True)
            settings.lock_dir.rmdir()

    def test_stops_clone_and_releases_lock_after_start_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary))
            created = []

            def vm_factory(*args):
                vm = FakeVM(*args, fail_start=True)
                created.append(vm)
                return vm

            controller = nightly.NightlyOrchestrator(settings, ["dev"], vm_factory=vm_factory)

            with self.assertRaisesRegex(nightly.NightlyError, "simulated start failure"):
                controller.run()

            self.assertEqual(created[0].stop_calls, 1)
            self.assertFalse(settings.lock_dir.exists())
            self.assertFalse(settings.status.exists())

    def test_quiet_lock_during_guest_start_stops_before_staging(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary))
            created = []

            def vm_factory(*args):
                vm = FakeVM(*args, quiet_during_start=True)
                created.append(vm)
                return vm

            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=vm_factory
            )
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                result = controller.run()

            self.assertEqual(result, 0)
            self.assertEqual(created[0].start_calls, 1)
            self.assertEqual(created[0].stop_calls, 1)
            self.assertEqual(created[0].run_calls, [])
            self.assertIn(
                "MAC-QUIET.lock appeared; no new nightly work will start", output.getvalue()
            )
            self.assertNotIn("staged runner source", output.getvalue())
            self.assertFalse(settings.lock_dir.exists())
            self.assertFalse(settings.status.exists())

    def test_quiet_lock_after_guest_start_skips_cleanly_without_staging(self):
        # The lock appears once the start has finished (session set) but before
        # staging: the run must stop the guest and exit 0, not fail on export.
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary))
            created = []

            def vm_factory(*args):
                vm = FakeVM(*args, quiet_after_start=True)
                created.append(vm)
                return vm

            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=vm_factory
            )
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                result = controller.run()

            self.assertEqual(result, 0, output.getvalue())
            self.assertEqual(created[0].stop_calls, 1)
            self.assertEqual(created[0].run_calls, [])
            self.assertNotIn("staged runner source", output.getvalue())
            self.assertNotIn("nightly inputs are not staged", output.getvalue())
            self.assertFalse(settings.lock_dir.exists())
            self.assertFalse(settings.status.exists())

    def test_second_signal_during_teardown_does_not_skip_cleanup(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary))
            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=FakeVM
            )

            def send_second_signal():
                os.kill(os.getpid(), signal.SIGTERM)
                return True

            controller.vm.terminate_start = send_second_signal
            old_handler = signal.signal(signal.SIGTERM, nightly.handle_signal)
            try:
                with self.assertRaises(SystemExit) as raised:
                    with contextlib.redirect_stdout(io.StringIO()):
                        controller.run()
            finally:
                signal.signal(signal.SIGTERM, old_handler)

            self.assertEqual(raised.exception.code, 128 + signal.SIGTERM)
            self.assertEqual(controller.vm.stop_calls, 1)
            self.assertFalse(settings.status.exists())
            self.assertFalse(settings.lock_dir.exists())


class NightlyRefreshDocumentationTests(unittest.TestCase):
    def test_refresh_checks_checkout_and_run_lock_and_reinstalls_launch_files(self):
        readme = (HERE / "README.md").read_text(encoding="utf-8")
        section = readme.split(
            "### Merlot macOS nightly and malbec mirror\n", 1
        )[1].split("\n### ", 1)[0]

        self.assertIn('cd "$HOME/experiments/274bot"', section)
        self.assertIn("git status --short --branch", section)
        self.assertIn("git log -1 --oneline --decorate", section)
        lock_check = 'if test -e "$NIGHTLY_MAC_ROOT/.mac-nightly.lock"; then'
        self.assertLess(section.index(lock_check), section.index("rsync -a --delete"))
        self.assertIn("After each runner refresh, repeat step 3", section)
        for name in (
            "pull-274.sh",
            "nightly-mac.sh",
            "malbec-mirror-pull.sh",
            "local.274bot-nightly-mac.plist",
            "local.274bot-nightly-malbec-pull.plist",
        ):
            self.assertIn(name, section)


def make_branch_repo(root: Path, name: str, *, branch: str = "dev",
                     files: dict | None = None) -> Path:
    """A git repo with `files` committed on `branch` (branch-list test helper)."""
    return shared_make_branch_repo(git, root, name, branch=branch, files=files,
                                   user="nightly-test")


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class MacBranchListTests(unittest.TestCase):
    def test_github_list_is_used_when_the_fetch_works(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            origin = make_branch_repo(root, "origin", branch="dev", files={
                "tools/nightly/branches.conf": "scratch-fix\ndev\n"})
            tip = git("rev-parse", "HEAD", cwd=origin)
            runner = root / "runner"
            subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
            (runner / "tools/nightly/branches.conf").write_text("stale-branch\n", encoding="utf-8")
            with mock.patch.dict(os.environ):
                os.environ.pop("NIGHTLY_BRANCHES", None)
                branches, info = nightly.resolve_branches(None, runner)
            self.assertEqual(branches, ["scratch-fix", "dev"])
            self.assertEqual(info["source"], "github")
            self.assertEqual(info["commit"], tip)

    def test_local_list_and_a_status_note_when_the_fetch_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            # No origin remote: the fetch must fail.
            runner = make_branch_repo(root, "runner", branch="dev", files={
                "tools/nightly/branches.conf": "# local list\nfix-line\ndev\n"})
            with mock.patch.dict(os.environ):
                os.environ.pop("NIGHTLY_BRANCHES", None)
                branches, info = nightly.resolve_branches(None, runner)
            self.assertEqual(branches, ["fix-line", "dev"])
            self.assertEqual(info["source"], "local")
            self.assertIn("fetch", info["note"])

    def test_requested_branches_win_without_a_fetch(self):
        with tempfile.TemporaryDirectory() as temporary:
            # No origin remote: a fetch attempt would fall back to local,
            # so the requested list proves no fetch was attempted.
            runner = make_branch_repo(Path(temporary), "runner", branch="dev", files={
                "tools/nightly/branches.conf": "fix-line\ndev\n"})
            with mock.patch.dict(os.environ):
                os.environ.pop("NIGHTLY_BRANCHES", None)
                branches, info = nightly.resolve_branches(["dev"], runner)
            self.assertEqual(branches, ["dev"])
            self.assertEqual(info["source"], "cli")

    def test_env_branches_win_without_a_fetch(self):
        with tempfile.TemporaryDirectory() as temporary:
            runner = make_branch_repo(Path(temporary), "runner", branch="dev", files={
                "tools/nightly/branches.conf": "fix-line\ndev\n"})
            with mock.patch.dict(os.environ, {"NIGHTLY_BRANCHES": "release/0.2.6 dev"}):
                branches, info = nightly.resolve_branches(None, runner)
            self.assertEqual(branches, ["release/0.2.6", "dev"])
            self.assertEqual(info["source"], "env")


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class MacSelfUpdateTests(unittest.TestCase):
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
                with tempfile.TemporaryDirectory() as temporary:
                    root = Path(temporary)
                    origin = make_branch_repo(root, "origin", branch="dev", files={
                        "tools/nightly/nightly-mac-guest.py": "# new\n"})
                    runner = root / "runner"
                    subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
                    script = runner / "tools/nightly/nightly-mac-guest.py"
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
                        info = nightly.maybe_self_update(runner, script, ["--branch", "dev"],
                                                         _exec=lambda *args: calls.append(args))
                    self.assertEqual(info["status"], "disabled")
                    self.assertEqual(script.read_text(encoding="utf-8"), before)
                    self.assertEqual(calls, [])

    def test_a_failed_self_check_keeps_the_old_code(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            origin = make_branch_repo(root, "origin", branch="dev", files={
                "tools/nightly/nightly-mac-guest.py": "# old controller\n"})
            runner = root / "runner"
            subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
            old_head = git("rev-parse", "HEAD", cwd=runner)
            (origin / "tools/nightly/nightly-mac-guest.py").write_text(
                "def broken(:\n", encoding="utf-8")
            git("add", ".", cwd=origin)
            git("-c", "user.name=nightly-test", "-c", "user.email=nightly@example.invalid",
                "commit", "-qm", "broken", cwd=origin)
            tip = git("rev-parse", "HEAD", cwd=origin)
            self.assertNotEqual(tip, old_head)
            script = runner / "tools/nightly/nightly-mac-guest.py"
            calls: list = []
            self.enable_update_env()
            info = nightly.maybe_self_update(runner, script, ["--branch", "dev"],
                                             _exec=lambda *args: calls.append(args))
            self.assertEqual(info["status"], "check-failed")
            self.assertEqual(info["to"], tip)
            self.assertEqual(script.read_text(encoding="utf-8"), "# old controller\n")
            self.assertEqual(git("rev-parse", "HEAD", cwd=runner), old_head)
            self.assertEqual(calls, [])

    def test_a_passing_self_check_updates_and_reexecs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            origin = root / "origin"
            origin.mkdir()
            git("init", "-q", cwd=origin)
            git("symbolic-ref", "HEAD", "refs/heads/dev", cwd=origin)
            shutil.copytree(HERE, origin / "tools/nightly",
                            ignore=shutil.ignore_patterns("__pycache__"))
            git("add", ".", cwd=origin)
            git("-c", "user.name=nightly-test", "-c", "user.email=nightly@example.invalid",
                "commit", "-qm", "controller", cwd=origin)
            runner = root / "runner"
            subprocess.run(["git", "clone", "-q", str(origin), str(runner)], check=True)
            probe = "# nightly self-update probe\n"
            with (origin / "tools/nightly/nightly-mac-guest.py").open("a", encoding="utf-8") as handle:
                handle.write(probe)
            git("add", ".", cwd=origin)
            git("-c", "user.name=nightly-test", "-c", "user.email=nightly@example.invalid",
                "commit", "-qm", "probe", cwd=origin)
            tip = git("rev-parse", "HEAD", cwd=origin)
            script = runner / "tools/nightly/nightly-mac-guest.py"
            calls: list = []
            self.enable_update_env()
            info = nightly.maybe_self_update(runner, script, ["--branch", "dev"],
                                             _exec=lambda *args: calls.append(args))
            self.assertIsNone(info)
            self.assertEqual(len(calls), 1)
            executable, argv, _env = calls[0]
            self.assertEqual(executable, sys.executable)
            self.assertEqual(argv[:2], [sys.executable, str(script)])
            self.assertEqual(argv[2:], ["--branch", "dev"])
            self.assertIn(probe, script.read_text(encoding="utf-8"))
            self.assertEqual(git("rev-parse", "HEAD", cwd=runner), tip)

    def test_status_records_branch_list_and_self_update(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            values = {key: str(root / key) for key in nightly.Settings.REQUIRED}
            settings = nightly.Settings(values)
            branch_list_info = {"source": "github", "commit": "a" * 40,
                                "note": "from origin/dev at " + "a" * 40}
            self_update_info = {"status": "check-failed", "from": "o" * 40, "to": "n" * 40,
                                "detail": "candidate origin/dev failed the self-check"}
            orchestrator = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=FakeVM,
                branch_list_info=branch_list_info, self_update_info=self_update_info)
            orchestrator.pins = {"dev": "a" * 40}
            orchestrator.write_status("testing")
            status = settings.status.read_text(encoding="utf-8")
            self.assertIn("branch_list_source=github", status)
            self.assertIn("branch_list_commit=" + "a" * 40, status)
            self.assertIn("self_update=check-failed", status)
            self.assertIn("self_update_detail=candidate origin/dev", status)


class ReexecTests(unittest.TestCase):
    def test_windows_reexec_waits_for_the_child_exit_code(self):
        seen: list = []

        def fake_run(args, env):
            seen.append((list(args), dict(env)))
            return subprocess.CompletedProcess(args, 42)

        with mock.patch.object(os, "name", "nt"):
            with mock.patch.object(subprocess, "run", side_effect=fake_run):
                with self.assertRaises(SystemExit) as exited:
                    nightly.reexec(sys.executable, [sys.executable, "nightly-mac-guest.py"],
                                   {"K": "V"})
        self.assertEqual(exited.exception.code, 42)
        self.assertEqual(seen, [([sys.executable, "nightly-mac-guest.py"], {"K": "V"})])

    def test_posix_reexec_replaces_the_process(self):
        with mock.patch.object(os, "name", "posix"):
            with mock.patch.object(os, "execvpe", create=True) as execvpe:
                with mock.patch.object(subprocess, "run",
                                       side_effect=AssertionError("must not spawn")):
                    nightly.reexec(sys.executable, [sys.executable, "nightly-mac-guest.py"],
                                   {"K": "V"})
        execvpe.assert_called_once_with(sys.executable, [sys.executable, "nightly-mac-guest.py"],
                                        {"K": "V"})


class NightlyHostAndCutoffTests(unittest.TestCase):
    def make_settings(self, root, overrides=None):
        return NightlyOrchestrationTests().make_settings(root, overrides)

    def test_headless_jobs_run_on_host_without_starting_tart(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(
                Path(temporary),
                {
                    "NIGHTLY_MAC_STEPS": "lanes",
                    "NIGHTLY_MAC_JOBS": "main,quest",
                    "NIGHTLY_INCLUDE_QUESTS": "0",
                    "NIGHTLY_MAC_ALL_IN_GUEST": "0",
                },
            )
            events = []
            created = []

            def vm_factory(*args):
                vm = FakeVM(*args)
                created.append(vm)
                return vm

            def host_job(branch, job, steps):
                events.append(("host", branch, job, tuple(steps)))
                return 0

            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=vm_factory, host_job_runner=host_job
            )
            controller.pins = {"dev": "a" * 40}
            controller.prepare_host = lambda: events.append(("prepare",))
            controller.publish_host_runs = lambda: events.append(("publish",))
            with mock.patch.object(controller, "check_disk", return_value=1000 * nightly.GIB):
                self.assertEqual(controller.run(), 0)
            self.assertEqual(
                events,
                [
                    ("prepare",),
                    ("host", "dev", "main", ("lanes",)),
                    ("host", "dev", "quest", ("lanes",)),
                    ("publish",),
                ],
            )
            self.assertEqual(created[0].start_calls, 0)
            self.assertEqual(created[0].stop_calls, 0)
            self.assertFalse(settings.lock_dir.exists())

    def test_default_plan_runs_lanes_before_gui_and_limits_tart_to_gui(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(
                Path(temporary),
                {"NIGHTLY_MAC_JOBS": "main,quest", "NIGHTLY_MAC_ALL_IN_GUEST": "0"},
            )
            events = []

            class OrderedVM(FakeVM):
                def start(vm, quiet_lock_check=None):
                    events.append(("guest-start",))
                    return super().start(quiet_lock_check)

            vm = OrderedVM(settings, lambda: 1000)

            def host_job(branch, job, steps):
                events.append(("host", branch, job, tuple(steps)))
                return 0

            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=lambda *_: vm, host_job_runner=host_job
            )
            controller.pins = {"dev": "a" * 40}
            controller.prepare_host = lambda: events.append(("prepare",))
            controller.publish_host_runs = lambda: events.append(("publish",))
            with mock.patch.object(controller, "check_disk", return_value=1000 * nightly.GIB):
                self.assertEqual(controller.run(), 0)
            self.assertEqual(
                events[:3],
                [("prepare",), ("host", "dev", "main", ("lanes",)), ("guest-start",)],
            )
            self.assertEqual(
                [key for _command, key in vm.run_calls],
                ["bootstrap", "dev-main"],
            )
            guest_commands = [command for command, key in vm.run_calls if key != "bootstrap"]
            self.assertTrue(all(
                dict(item.split("=", 1) for item in command[1:] if "=" in item)
                ["NIGHTLY_STEPS"] == "panel,tui"
                for command in guest_commands
            ))
            self.assertEqual(vm.stop_calls, 1)

    def test_split_guest_run_names_are_distinct_from_reserved_host_runs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(
                root / "split",
                {"NIGHTLY_MAC_JOBS": "main", "NIGHTLY_MAC_ALL_IN_GUEST": "0"},
            )
            vm = FakeVM(settings, lambda: 1000)
            vm.start()
            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=lambda *_: vm
            )
            controller.pins = {"dev": "a" * 40}
            controller.input_root = root / "guest-input"
            controller.host_work = root / "host-work"
            controller.host_root = root / "host-root"
            controller.host_home = root / "host-home"
            controller.host_input_root = root / "host-input"
            for path in (
                controller.host_work, controller.host_root, controller.host_home,
                controller.host_input_root,
            ):
                path.mkdir()
            tools = {
                "home": str(root / "guest-home"), "tmp": str(root / "guest-tmp"),
                "node_bin": str(root / "node/bin"), "cargo_home": str(root / "cargo"),
                "rustup_home": str(root / "rustup"), "isohome": str(root / "isohome"),
                "python": sys.executable, "typescript_runner": str(root / "tsx"),
            }
            with mock.patch.object(nightly, "runner_head", return_value="b" * 40):
                host_env = controller.job_environment(
                    "dev", "main", tools, host=True, steps=controller.host_steps("main")
                )
                guest_command = controller.guest_command("dev", "main", tools)
            guest_env = dict(
                value.split("=", 1) for value in guest_command[1:] if "=" in value
            )
            self.assertEqual(host_env["NIGHTLY_RUN_SUFFIX"], "-mac")
            self.assertEqual(guest_env["NIGHTLY_RUN_SUFFIX"], "-mac-gui")
            self.assertEqual(host_env["NIGHTLY_RUN_ID"], guest_env["NIGHTLY_RUN_ID"])

            host_run_name = f"2026-11-26-dev-{'a' * 9}{host_env['NIGHTLY_RUN_SUFFIX']}"
            host_run = controller.host_root / "runs" / host_run_name
            host_run.mkdir(parents=True)
            (host_run / "summary.json").write_text("{}\n", encoding="utf-8")
            (host_run / "DONE").write_text("completed\n", encoding="utf-8")
            guest_reservation = (
                Path(vm.session["guest_home"]) / "nightly" / "runs" / host_run_name
            )
            with mock.patch.object(vm, "guest_sh") as guest_sh:
                controller.reserve_host_run_names()
                self.assertEqual(controller.host_run_names, [host_run_name])
                self.assertIn(nightly.shell_quote(str(guest_reservation)),
                              guest_sh.call_args.args[0])
                controller.remove_host_run_reservations("dev", "main")
                self.assertIn(nightly.shell_quote(str(guest_reservation)),
                              guest_sh.call_args_list[1].args[0])
            self.assertEqual(controller.host_run_names, [])

            for name, overrides in (
                ("all-in-guest", {"NIGHTLY_MAC_ALL_IN_GUEST": "1"}),
                ("single-phase", {
                    "NIGHTLY_MAC_STEPS": "panel", "NIGHTLY_MAC_ALL_IN_GUEST": "0",
                }),
            ):
                variant_root = root / name
                variant_settings = self.make_settings(variant_root, overrides)
                variant_vm = FakeVM(variant_settings, lambda: 1000)
                variant_vm.start()
                variant = nightly.NightlyOrchestrator(
                    variant_settings, ["dev"], vm_factory=lambda *_: variant_vm
                )
                variant.pins = {"dev": "a" * 40}
                variant.input_root = variant_root / "guest-input"
                with mock.patch.object(nightly, "runner_head", return_value="b" * 40):
                    command = variant.guest_command("dev", "main", tools)
                variant_env = dict(
                    value.split("=", 1) for value in command[1:] if "=" in value
                )
                self.assertEqual(variant_env["NIGHTLY_RUN_SUFFIX"], "-mac")

    def test_next_cutoff_uses_local_calendar_date_across_dst(self):
        import datetime as dt

        with local_timezone("America/New_York"):
            cases = (
                ("2027-03-13T20:00:00-05:00", "2027-03-14T07:30:00-04:00"),
                ("2026-10-31T20:00:00-04:00", "2026-11-01T07:30:00-05:00"),
            )
            for start, expected in cases:
                with self.subTest(start=start):
                    cutoff = nightly.next_cutoff(dt.datetime.fromisoformat(start), (7, 30))
                    self.assertEqual(cutoff.isoformat(), expected)


    def test_cutoff_status_preserves_tart_vm_marker_and_calculates_next_morning(self):
        import datetime as dt

        with local_timezone("America/New_York"):
            with tempfile.TemporaryDirectory() as temporary:
                settings = self.make_settings(
                    Path(temporary), {"NIGHTLY_MAC_CUTOFF_LOCAL": "07:30"}
                )
                moment = [dt.datetime.fromisoformat("2026-11-24T20:00:00-05:00")]
                controller = nightly.NightlyOrchestrator(
                    settings, ["dev"], clock=lambda: moment[0]
                )
                controller.vm.session_id = "nightly-test"
                controller.write_status("running")
                status = settings.status.read_text(encoding="utf-8")
                self.assertIn("vm_id=nightly-test\n", status)
                self.assertIn("next_stop=2026-11-25T07:30:00-05:00\n", status)
                self.assertIn("cutoff_reached=false\n", status)
                self.assertFalse(controller.cutoff_reached())
                moment[0] = dt.datetime.fromisoformat("2026-11-25T07:30:00-05:00")
                self.assertTrue(controller.cutoff_reached())

    def test_cutoff_is_recorded_when_quiet_lock_is_also_set(self):
        import datetime as dt

        with local_timezone("America/New_York"):
            with tempfile.TemporaryDirectory() as temporary:
                settings = self.make_settings(
                    Path(temporary), {"NIGHTLY_MAC_CUTOFF_LOCAL": "07:30"}
                )
                now = dt.datetime.fromisoformat("2026-11-25T07:30:00-05:00")
                controller = nightly.NightlyOrchestrator(
                    settings, ["dev"], vm_factory=FakeVM, clock=lambda: now
                )
                controller.owned_lock = True
                settings.quiet_lock.touch()

                self.assertTrue(controller.sync_nightly_stop())
                self.assertTrue(controller.cutoff_reached_flag)
                self.assertIn(
                    "cutoff_reached=true\n", settings.status.read_text(encoding="utf-8")
                )

    def test_cutoff_reached_before_first_job_is_a_clean_no_guest_exit(self):
        import datetime as dt

        with local_timezone("America/New_York"):
            with tempfile.TemporaryDirectory() as temporary:
                settings = self.make_settings(
                    Path(temporary),
                    {
                        "NIGHTLY_MAC_JOBS": "main",
                        "NIGHTLY_MAC_CUTOFF_LOCAL": "20:00",
                    },
                )
                now = dt.datetime.fromisoformat("2026-11-24T20:00:00-05:00")
                vm = FakeVM(settings, lambda: 1000)
                controller = nightly.NightlyOrchestrator(
                    settings, ["dev"], vm_factory=lambda *_: vm, clock=lambda: now
                )
                with mock.patch.object(controller, "check_disk", return_value=1000 * nightly.GIB):
                    self.assertEqual(controller.run(), 0)
                self.assertEqual(vm.start_calls, 0)
                self.assertFalse(settings.lock_dir.exists())


    def test_all_in_guest_is_an_explicit_opt_in_fallback(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(
                Path(temporary),
                {
                    "NIGHTLY_MAC_JOBS": "main",
                    "NIGHTLY_MAC_STEPS": "lanes",
                    "NIGHTLY_MAC_ALL_IN_GUEST": "1",
                },
            )
            vm = FakeVM(settings, lambda: 1000)
            host_calls = []
            controller = nightly.NightlyOrchestrator(
                settings, ["dev"], vm_factory=lambda *_: vm,
                host_job_runner=lambda *args: host_calls.append(args) or 0,
            )
            with mock.patch.object(controller, "check_disk", return_value=1000 * nightly.GIB):
                self.assertEqual(controller.run(), 0)
            self.assertEqual(host_calls, [])
            self.assertEqual([key for _command, key in vm.run_calls],
                             ["bootstrap", "dev-main"])
            command = vm.run_calls[-1][0]
            self.assertIn("NIGHTLY_STEPS=lanes", command)

    def test_cutoff_between_host_jobs_skips_the_next_job_cleanly(self):
        import datetime as dt

        with local_timezone("America/New_York"):
            with tempfile.TemporaryDirectory() as temporary:
                settings = self.make_settings(
                    Path(temporary),
                    {
                        "NIGHTLY_MAC_JOBS": "main,quest",
                        "NIGHTLY_MAC_STEPS": "lanes",
                        "NIGHTLY_INCLUDE_QUESTS": "0",
                        "NIGHTLY_MAC_CUTOFF_LOCAL": "20:01",
                        "NIGHTLY_MAC_ALL_IN_GUEST": "0",
                    },
                )
                moment = [dt.datetime.fromisoformat("2026-11-24T20:00:00-05:00")]
                vm = FakeVM(settings, lambda: 1000)
                host_jobs = []

                def host_job(branch, job, steps):
                    host_jobs.append((branch, job, tuple(steps)))
                    moment[0] = dt.datetime.fromisoformat("2026-11-24T20:01:00-05:00")
                    return 0

                controller = nightly.NightlyOrchestrator(
                    settings, ["dev"], vm_factory=lambda *_: vm,
                    host_job_runner=host_job, clock=lambda: moment[0],
                )
                controller.pins = {"dev": "a" * 40}
                controller.prepare_host = lambda: None
                controller.publish_host_runs = lambda: None
                with mock.patch.object(controller, "check_disk", return_value=1000 * nightly.GIB):
                    self.assertEqual(controller.run(), 0)
                self.assertEqual(host_jobs, [("dev", "main", ("lanes",))])
                self.assertEqual(vm.start_calls, 0)

    def test_unconfigured_cutoff_writes_null_next_stop(self):
        with tempfile.TemporaryDirectory() as temporary:
            settings = self.make_settings(Path(temporary))
            controller = nightly.NightlyOrchestrator(settings, ["dev"])
            controller.write_status("starting")
            self.assertIn("next_stop=null\n", settings.status.read_text(encoding="utf-8"))

    def test_log_truncation_resets_incremental_cursor(self):
        vm = nightly.TartVM(SimpleNamespace(), lambda: 200 * nightly.GIB)
        vm.session = {"guest_home": "/Users/bot/headed/nightly-test"}
        vm.supervisor_path = Path("/tmp/supervisor.sh")
        states = [
            "",
            "__RUNNING__\nold one\nold two\n__NIGHTLY_LINE_COUNT__=2\n",
            "__RUNNING__\n__NIGHTLY_LINE_COUNT__=1\n",
            "__DONE__0\nnew log contents\n__NIGHTLY_LINE_COUNT__=1\n",
        ]
        guest = mock.Mock(side_effect=states)
        output = io.StringIO()
        with mock.patch.object(vm, "guest_sh", guest), \
                mock.patch.object(nightly.time, "sleep"), contextlib.redirect_stdout(output):
            self.assertEqual(
                vm.run_supervised(["/usr/bin/python3", "runner.py"], "dev-main", lambda: False),
                0,
            )

        poll_commands = [call.args[0] for call in guest.call_args_list[1:]]
        self.assertIn("tail -n +1", poll_commands[0])
        self.assertIn("tail -n +3", poll_commands[1])
        self.assertIn("tail -n +1", poll_commands[2])
        self.assertIn("new log contents", output.getvalue())


class MacHeadlessWorkRootTests(unittest.TestCase):
    """The headless workspace lives under the writable scratch root even when
    the free-space floor volume (disk_root) is a read-only mount."""

    def make_settings(self, root, overrides=None):
        return NightlyOrchestrationTests().make_settings(root, overrides)

    def test_prepare_host_succeeds_when_disk_root_is_read_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            # The floor probe reads disk_root, but nothing may be written
            # there; production points NIGHTLY_MAC_DISK_ROOT at "/" while the
            # writable scratch root is NIGHTLY_MAC_ROOT.
            settings = self.make_settings(root)
            settings.disk_root.chmod(0o555)
            try:
                controller = nightly.NightlyOrchestrator(settings, ["dev"])
                controller.stage_input_tree = lambda input_root: input_root.mkdir()
                tools = {"python": sys.executable}
                with mock.patch.object(nightly, "guest_bootstrap", return_value=tools), \
                        mock.patch("shutil.disk_usage") as disk_usage:
                    disk_usage.return_value = mock.Mock(free=1000 * nightly.GIB)
                    controller.prepare_host()
                self.assertEqual(controller.host_tools, tools)
                self.assertEqual(controller.host_work.parent, settings.root)
                self.assertTrue(controller.host_work.is_dir())
                self.assertTrue(
                    controller.host_work.name.startswith(".nightly-mac-headless-")
                )
                self.assertTrue(disk_usage.call_args_list)
                for call in disk_usage.call_args_list:
                    self.assertEqual(call.args, (str(settings.disk_root),))
            finally:
                settings.disk_root.chmod(0o755)

    def test_check_disk_floors_disk_root_only_not_a_distinct_root(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            settings = self.make_settings(root)
            controller = nightly.NightlyOrchestrator(settings, ["dev"])
            # settings.root may be a different volume below the floor; the
            # floor binds disk_root only, so check_disk must probe disk_root
            # alone and never fail the night on the root volume.
            devices = {str(settings.root): 11, str(settings.disk_root): 22}
            with mock.patch(
                    "os.stat",
                    side_effect=lambda path: SimpleNamespace(st_dev=devices[str(path)])), \
                    mock.patch("shutil.disk_usage",
                               side_effect=[mock.Mock(free=1000 * nightly.GIB)]) as disk_usage:
                free = controller.check_disk()
            self.assertEqual(free, 1000 * nightly.GIB)
            self.assertEqual(
                [call.args[0] for call in disk_usage.call_args_list],
                [str(settings.disk_root)],
            )

class TartSupervisorIncrementalLogTests(unittest.TestCase):
    def test_overlapping_guest_log_poll_does_not_duplicate_start_line(self):
        vm = nightly.TartVM(SimpleNamespace(), lambda: 200 * nightly.GIB)
        vm.session = {"guest_home": "/Users/bot/headed/nightly-test"}
        vm.supervisor_path = Path("/tmp/supervisor.sh")
        states = [
            "",
            "__RUNNING__\nnightly start: branches ['dev']\n__NIGHTLY_LINE_COUNT__=1\n",
            "__RUNNING__\nbranch list: origin/dev\n__NIGHTLY_LINE_COUNT__=2\n",
            "__DONE__0\nnightly done\n__NIGHTLY_LINE_COUNT__=3\n",
        ]
        guest = mock.Mock(side_effect=states)
        output = io.StringIO()
        with mock.patch.object(vm, "guest_sh", guest), \
                mock.patch.object(nightly.time, "sleep"), contextlib.redirect_stdout(output):
            self.assertEqual(
                vm.run_supervised(["/usr/bin/python3", "runner.py"], "dev-main", lambda: False),
                0,
            )
        self.assertEqual(output.getvalue().count("nightly start:"), 1)

class MacEngineSlotMappingTests(unittest.TestCase):
    def test_privileged_http_ports_map_above_1024_for_guest_reverse_forwards(self):
        guest_slots, forwards, count = nightly.guest_engine_slot_mapping(
            "43596:82,43597:83,43620:2086"
        )
        self.assertEqual(count, 3)
        self.assertEqual(guest_slots, "43596:1082,43597:1083,43620:2086")
        self.assertEqual(
            forwards,
            "43596:43596,1082:82,43597:43597,1083:83,43620:43620,2086:2086",
        )
        with self.assertRaises(nightly.NightlyError):
            nightly.guest_engine_slot_mapping("43596:80")  # collides with 1080
        with self.assertRaises(nightly.NightlyError):
            nightly.guest_engine_slot_mapping("43596:82,43596:83")  # duplicate game port
        with self.assertRaises(nightly.NightlyError):
            nightly.guest_engine_slot_mapping("2000:2000")  # game == http
        with self.assertRaises(nightly.NightlyError):
            nightly.guest_engine_slot_mapping("1080:82")  # collides with reserved 1080


if __name__ == "__main__":
    unittest.main()
