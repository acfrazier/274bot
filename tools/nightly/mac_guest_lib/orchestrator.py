"""The host controller: staging, guest jobs, host jobs, publication, and run().

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import datetime as dt
import json
import os
import re
import selectors
import shutil
import signal
import subprocess
import tempfile
import time
import uuid
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple

import nightly_mac_guest
from .orchestrator_hosts import HostJobsMixin
from .orchestrator_staging import StagingMixin


class _RunOutcome:
    """The run() result and error state shared by the phases and teardown."""

    def __init__(self) -> None:
        self.result = 0
        self.error: Optional[BaseException] = None


def _floor_free(settings: nightly_mac_guest.Settings, path: Path) -> int:
    """The free space on `path`'s volume, refused at or below the floor."""
    try:
        free = shutil.disk_usage(str(path)).free
    except OSError as error:
        raise nightly_mac_guest.DiskFloorError(f"cannot read scratch free space: {error}") from error
    if free <= settings.min_free_bytes:
        free_gib = free / nightly_mac_guest.GIB
        raise nightly_mac_guest.DiskFloorError(
            f"{path} has {free_gib:.1f} GiB free, at or below the "
            f"{settings.min_free_gib} GiB floor"
        )
    return free


class NightlyOrchestrator(HostJobsMixin, StagingMixin):
    def __init__(self, settings: nightly_mac_guest.Settings, branches: Sequence[str],
                 vm_factory: Callable[..., nightly_mac_guest.TartVM] = nightly_mac_guest.TartVM,
                 branch_list_info: Optional[Dict[str, str]] = None,
                 self_update_info: Optional[Dict[str, str]] = None,
                 host_job_runner: Optional[Callable[[str, str, Sequence[str]], int]] = None,
                 clock: Optional[Callable[[], dt.datetime]] = None):
        self.settings = settings
        self.branches = list(branches)
        self.branch_list_info = branch_list_info
        self.self_update_info = self_update_info
        self.host_job_runner = host_job_runner
        self.clock = clock or (lambda: dt.datetime.now().astimezone())
        self.cutoff_at = nightly_mac_guest.next_cutoff(self.clock(), settings.cutoff_local)
        self.cutoff_reached_flag = False
        self.run_id = uuid.uuid4().hex
        self.vm = vm_factory(settings, self.check_disk)
        self.session: Optional[Dict[str, Any]] = None
        self.input_root: Optional[Path] = None
        self.control_root: Optional[Path] = None
        self.host_work: Optional[Path] = None
        self.host_root: Optional[Path] = None
        self.host_home: Optional[Path] = None
        self.host_input_root: Optional[Path] = None
        self.host_tools: Optional[Dict[str, str]] = None
        self.host_run_names: List[str] = []
        self.host_published = False
        self.pins: Dict[str, str] = {}
        self.engine_commits: Dict[str, Dict[str, object]] = {}
        self.previous_runs_root: Optional[Path] = None
        self.input_unavailable: Optional[str] = None
        self.owned_lock = False
        self.quiet_stopped = False
        self.published_ok = False
        self.stop_ok = False
        self.run_failures: List[str] = []
        self.active_job = "starting"
        self.started = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())

    def selected_steps(self, job: str) -> Tuple[str, ...]:
        if self.settings.steps is not None:
            return tuple(self.settings.steps.split(","))
        return ("lanes", "panel", "tui") if job == "main" else ("panel", "tui")

    def host_steps(self, job: str) -> Tuple[str, ...]:
        if self.settings.all_in_guest:
            return ()
        return tuple(step for step in self.selected_steps(job) if step == "lanes")

    def guest_steps(self, job: str) -> Tuple[str, ...]:
        host = set(self.host_steps(job))
        return tuple(step for step in self.selected_steps(job) if step not in host)

    def cutoff_reached(self) -> bool:
        if self.cutoff_at is None:
            return False
        current = self.clock()
        current = current.astimezone()
        reached = current >= self.cutoff_at
        if reached and not self.cutoff_reached_flag:
            self.cutoff_reached_flag = True
            nightly_mac_guest.log(f"morning cutoff reached at {self.cutoff_at.isoformat(timespec='seconds')}; "
                "no new work will start")
            if self.owned_lock:
                self.write_status("cutoff reached")
        return reached

    def sync_nightly_stop(self) -> bool:
        quiet = self.sync_quiet_lock()
        cutoff = self.cutoff_reached()
        return quiet or cutoff

    def check_disk(self) -> int:
        # The floor binds disk_root only. settings.root carries the headless
        # workspace (prepare_host writes it there) but may be a different,
        # smaller volume than the floor probe; a floor on it would fail a night
        # mid-run on a volume the workspace never fills.
        return _floor_free(self.settings, self.settings.disk_root)

    def acquire_lock(self) -> bool:
        self.settings.root.mkdir(parents=True, exist_ok=True)
        self.settings.runs.mkdir(parents=True, exist_ok=True)
        if self.settings.quiet_lock.exists():
            nightly_mac_guest.log(f"skipped because MAC-QUIET.lock exists: {self.settings.quiet_lock}")
            return False
        if not self._claim_lock_dir():
            return False
        self.owned_lock = True
        try:
            self.write_status("starting")
        except Exception:
            self.settings.lock_dir.rmdir()
            self.owned_lock = False
            raise
        return True

    def _stale_lock_pid(self) -> Optional[int]:
        try:
            text = self.settings.status.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None
        for line in text.splitlines():
            if line.startswith("pid="):
                try:
                    pid = int(line.split("=", 1)[1].strip())
                except ValueError:
                    return None
                if pid <= 0:
                    return None
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    return pid
                except PermissionError:
                    return None
                return None
        return None

    def _claim_lock_dir(self) -> bool:
        try:
            self.settings.lock_dir.mkdir()
            return True
        except FileExistsError:
            stale_pid = self._stale_lock_pid()
            if stale_pid is None:
                nightly_mac_guest.log(f"another Mac nightly owns {self.settings.lock_dir}")
                return False
            nightly_mac_guest.log(
                f"reclaiming stale {self.settings.lock_dir} left by dead pid {stale_pid}"
            )
            self.settings.status.unlink(missing_ok=True)
            try:
                self.settings.lock_dir.rmdir()
            except OSError:
                nightly_mac_guest.log(f"another Mac nightly owns {self.settings.lock_dir}")
                return False
            try:
                self.settings.lock_dir.mkdir()
                return True
            except FileExistsError:
                nightly_mac_guest.log(f"another Mac nightly owns {self.settings.lock_dir}")
                return False

    def write_status(self, state: str) -> None:
        status = self.settings.status
        status.parent.mkdir(parents=True, exist_ok=True)
        next_stop = self.cutoff_at.isoformat(timespec="seconds") if self.cutoff_at else "null"
        lines = [
            f"pid={os.getpid()}", f"job={self.active_job}", f"state={state}",
            f"started={self.started}",
            f"updated={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}",
            f"quiet_lock={self.settings.quiet_lock}",
            f"dev_commit={self.pins.get('dev', '')}",
            f"branches={','.join(self.branches)}",
            f"next_stop={next_stop}",
            f"cutoff_reached={'true' if self.cutoff_reached_flag else 'false'}",
        ]
        if self.branch_list_info is not None:
            lines.append(f"branch_list_source={self.branch_list_info.get('source', '')}")
            lines.append(f"branch_list_commit={self.branch_list_info.get('commit', '')}")
            if self.branch_list_info.get("note"):
                lines.append(f"branch_list_note={self.branch_list_info['note']}")
        if self.self_update_info is not None:
            lines.append(f"self_update={self.self_update_info.get('status', '')}")
            if self.self_update_info.get("detail"):
                lines.append(f"self_update_detail={self.self_update_info['detail']}")
        if self.vm.session_id:
            lines.append(f"vm_id={self.vm.session_id}")
        for branch, commit in self.pins.items():
            lines.append(f"commit_{nightly_mac_guest.branch_slug(branch)}={commit}")
        temporary = status.with_name(status.name + f".tmp.{os.getpid()}")
        temporary.write_text("\n".join(lines) + "\n", encoding="utf-8")
        os.replace(str(temporary), str(status))

    def prepare_host(self) -> None:
        if self.host_tools is not None:
            return
        self.check_disk()
        # disk_root is only the free-space floor probe and may be a read-only
        # mount (production sets NIGHTLY_MAC_DISK_ROOT=/); the workspace is
        # written under the scratch root instead.
        self.settings.root.mkdir(parents=True, exist_ok=True)
        self.host_work = Path(tempfile.mkdtemp(
            prefix=".nightly-mac-headless-", dir=str(self.settings.root)
        ))
        self.host_root = self.host_work / "nightly"
        self.host_home = self.host_work / "guest-home"
        self.host_input_root = self.host_work / "input"
        self.host_root.mkdir()
        self.host_home.mkdir()
        self.stage_input_tree(self.host_input_root)
        for path in sorted(self.host_input_root.iterdir(), key=lambda item: item.name):
            nightly_mac_guest.make_readonly(path)
        nightly_mac_guest.make_readonly(self.host_input_root)
        self.host_tools = nightly_mac_guest.guest_bootstrap(self.host_input_root, self.host_root, self.host_home)
        self.check_disk()
        self.write_status("headless host dependencies ready")
        nightly_mac_guest.log("headless host toolchains ready in throwaway scratch HOME")

    def sync_quiet_lock(self) -> bool:
        if self.settings.quiet_lock.exists() and not self.quiet_stopped:
            self._announce_quiet_lock()
            self.quiet_stopped = True
        return self.quiet_stopped

    def _announce_quiet_lock(self) -> None:
        if self.vm.session is not None:
            quiet_path = f"{nightly_mac_guest.GUEST_SHARE}/quiet/MAC-QUIET.lock"
            self.vm.guest_sh("mkdir -p " + nightly_mac_guest.shell_quote(f"{nightly_mac_guest.GUEST_SHARE}/quiet") +
                             " && touch " + nightly_mac_guest.shell_quote(quiet_path))
            nightly_mac_guest.log("MAC-QUIET.lock appeared; guest live cells will stop at the next boundary")
        elif self.host_tools is not None:
            nightly_mac_guest.log("MAC-QUIET.lock appeared; headless work will stop before the next job")
        else:
            nightly_mac_guest.log("MAC-QUIET.lock appeared; no new nightly work will start")

    def run_bootstrap(self) -> Dict[str, str]:
        paths = self.input_paths()
        self.active_job = "guest bootstrap"
        self.write_status("bootstrapping guest dependencies")
        command = [
            "/usr/bin/python3", paths["script"], "--guest-bootstrap", paths["input"],
            paths["guest_root"], paths["guest_home"],
        ]
        code = self.vm.run_supervised(command, "bootstrap", self.sync_quiet_lock)
        if code:
            raise nightly_mac_guest.NightlyError(f"guest dependency bootstrap failed with exit {code}")
        raw = self.vm.guest_sh("cat " + nightly_mac_guest.shell_quote(paths["guest_root"] + "/toolchains.json"))
        try:
            tools = json.loads(raw)
        except ValueError as error:
            raise nightly_mac_guest.NightlyError(f"guest bootstrap returned invalid toolchain metadata: {error}") from error
        for key in ("python", "cargo_home", "rustup_home", "node_bin", "home", "tmp", "isohome",
                    "typescript_runner"):
            if key not in tools:
                raise nightly_mac_guest.NightlyError(f"guest bootstrap omitted {key}")
        nightly_mac_guest.log("guest dependencies ready: " + ", ".join(
            tools[key] for key in ("python_version", "rustc", "node", "npm") if key in tools))
        return tools

    def job_environment(self, branch: str, job: str, tools: Dict[str, str], *,
                        host: bool = False, steps: Optional[Sequence[str]] = None) -> Dict[str, str]:
        paths = self.host_paths() if host else self.input_paths()
        env = self._job_base_environment(paths, tools, job=job, main=job == "main",
                                         host=host, steps=steps)
        self._job_context_environment(env, paths, job, job == "main", host)
        self._job_optional_environment(env, paths)
        return env

    def _job_base_environment(self, paths: Dict[str, str], tools: Dict[str, str], *,
                              job: str, main: bool, host: bool,
                              steps: Optional[Sequence[str]] = None) -> Dict[str, str]:
        root = paths["guest_root"]
        step_list = tuple(steps) if steps is not None else self.selected_steps(job)
        run_suffix = "-mac" if main else "-mac-quest"
        if not host and self.host_steps(job) and self.guest_steps(job):
            run_suffix += "-gui"
        return {
            "HOME": tools["home"],
            "TMPDIR": tools["tmp"],
            "PATH": os.pathsep.join((tools["node_bin"], str(Path(tools["cargo_home"]) / "bin"),
                                     str(Path(paths["tools_root"]) / "bin"),
                                     "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin")),
            "CARGO_HOME": tools["cargo_home"],
            "RUSTUP_HOME": tools["rustup_home"],
            "NIGHTLY_ROOT": root,
            "NIGHTLY_RUNS_ROOT": f"{root}/runs",
            "NIGHTLY_REPO": paths["source"],
            "NIGHTLY_FRESH_TREES": "1",
            "NIGHTLY_CATALOG": paths["catalog"],
            "NIGHTLY_NAV_SNAPSHOT": paths["nav_snapshot"],
            "NIGHTLY_NAV_FIXTURE": (
                f"{paths['fixtures']}/nav-fixture.navpack" if self.settings.nav_fixture is not None
                else f"{paths['fixtures']}/274bot-289-v19.navpack"
            ),
            "NIGHTLY_INSPECT_BASELINE": f"{paths['fixtures']}/inspect.fb",
            "NIGHTLY_QUIET_LOCK": paths["quiet_lock"],
            "NIGHTLY_ISOHOME": tools["isohome"],
            "ISOHOME_ROOT": f"{paths['guest_home']}/isohome",
            "NIGHTLY_PYTHON": tools["python"],
            "BUN_EXECUTABLE": tools["typescript_runner"],
            "NIGHTLY_REVISION": "289",
            "NIGHTLY_ENGINE": "remote" if main else "local",
            "NIGHTLY_ENGINE_HOST": "127.0.0.1",
            "NIGHTLY_TZ": "America/New_York",
            "NIGHTLY_PANEL_PARALLEL": str(self.settings.panel_parallel or 3),
            "NIGHTLY_PARALLEL": str(self.settings.parallel or 6),
            "NIGHTLY_INCLUDE_QUESTS": "1" if self.settings.include_quests else "0",
            "NIGHTLY_TUI_DEADLINE_S": "21600" if main else "43200",
            "NIGHTLY_PANEL_DEADLINE_S": "12600" if main else "28800",
            "NIGHTLY_TARGET_CAP_GB": "32",
            "NIGHTLY_MIN_FREE_GB": "35",
            "NIGHTLY_JOB": job,
            "NIGHTLY_STEPS": ",".join(step_list),
            "NIGHTLY_PROFILE": "local-289" if main else "local-289q",
            "NIGHTLY_ENGINE_LABEL": "Engine A" if main else "Engine Q",
            "NIGHTLY_GAME_PORT": "44594" if main else "44694",
            "NIGHTLY_HTTP_PORT": "1080" if main else "1180",
            "NIGHTLY_ENGINE_PRISTINE": f"{root}/engine-pristine" if main else f"{root}/engine-q-pristine",
            "NIGHTLY_ENGINE_RUN": f"{root}/engine-run" if main else f"{root}/engine-q-run",
            "NIGHTLY_ENGINE_SCRIPT_REVISION": "289" if main else "289q",
            "NIGHTLY_RUN_SUFFIX": run_suffix,
            "NIGHTLY_NAME_PREFIX": "nm" if main else "nq",
            "NIGHTLY_PURGED_DATA_DIR": paths["purged_data"],
            "NIGHTLY_PANEL_NAME_PREFIX": "nmp" if main else "nqp",
            "NIGHTLY_RUN_ID": self.run_id,
        }

    def _job_context_environment(self, env: Dict[str, str], paths: Dict[str, str],
                                 job: str, main: bool, host: bool) -> None:
        if main and self.settings.engine_slots:
            env["NIGHTLY_ENGINE_SLOTS"] = (
                self.settings.engine_slots if host else self.settings.guest_engine_slots
            )
        if self.cutoff_at is not None:
            env["NIGHTLY_CUTOFF_AT"] = self.cutoff_at.isoformat(timespec="seconds")
        if not host and self.previous_runs_root is not None:
            env["NIGHTLY_PREVIOUS_RUNS_ROOT"] = paths["previous_runs"]
        rerun_override = os.environ.get("NIGHTLY_RERUN_UNCHANGED")
        if rerun_override is not None:
            env["NIGHTLY_RERUN_UNCHANGED"] = rerun_override
        env["NIGHTLY_RUNNER_COMMIT"] = nightly_mac_guest.runner_head(self.settings.runner)
        commits = self.engine_commits.get(job)
        if commits is not None:
            env["NIGHTLY_ENGINE_COMMITS"] = json.dumps(commits, sort_keys=True)
        env["NIGHTLY_SELF_UPDATE"] = "0"
        if self.self_update_info is not None:
            env["NIGHTLY_SELF_UPDATE_INFO"] = json.dumps(
                self.self_update_info, sort_keys=True
            )
        if self.input_unavailable:
            env["NIGHTLY_INPUT_UNAVAILABLE"] = self.input_unavailable

    def _job_optional_environment(self, env: Dict[str, str], paths: Dict[str, str]) -> None:
        if self.settings.lockstep:
            env["NIGHTLY_LOCKSTEP"] = "1"
            if self.settings.lockstep_engine is not None:
                env["NIGHTLY_LOCKSTEP_ENGINE"] = f"{paths['guest_root']}/lockstep-engine"
        if self.settings.game_data_274_engine is not None:
            env["NIGHTLY_GAME_DATA_274_ENGINE"] = paths["game_data_274_engine"]
        if self.settings.game_data_274_content is not None:
            env["NIGHTLY_GAME_DATA_274_CONTENT"] = paths["game_data_274_content"]
        for source, key, path_key in (
            (self.settings.frozen_catalog, "NIGHTLY_FROZEN_CATALOG", "frozen_catalog"),
            (self.settings.catalogs_root, "NIGHTLY_CATALOGS_ROOT", "catalogs_root"),
            (self.settings.multiway_csv, "NIGHTLY_MULTIWAY_CSV", "multiway_csv"),
        ):
            if source is not None:
                env[key] = paths[path_key]

    def guest_command(self, branch: str, job: str, tools: Dict[str, str]) -> List[str]:
        paths = self.input_paths()
        env = self.job_environment(branch, job, tools, steps=self.guest_steps(job))
        command = ["/usr/bin/env"]
        command.extend(f"{key}={value}" for key, value in env.items())
        command.extend([tools["python"], "-u", f"{paths['runner']}/tools/nightly/run_nightly.py",
                        "--branch", branch])
        if self.settings.lanes is not None:
            command.extend(["--lanes", self.settings.lanes])
        if self.settings.cells is not None:
            command.extend(["--cells", self.settings.cells])
        return command

    def run(self) -> int:
        self.settings.validate()
        self.check_disk()
        if not self.acquire_lock():
            return 0
        outcome = _RunOutcome()
        try:
            self._run_body(outcome)
        except BaseException as caught:
            outcome.error = caught
            outcome.result = 1
        finally:
            self._run_teardown(outcome)
        error = outcome.error
        if error is not None:
            if isinstance(error, KeyboardInterrupt):
                raise error
            if isinstance(error, SystemExit):
                raise error
            if isinstance(error, Exception):
                raise error
            raise nightly_mac_guest.NightlyError(str(error))
        if self.run_failures:
            nightly_mac_guest.log("required job failures: " + "; ".join(self.run_failures))
        return outcome.result

    def _run_body(self, outcome: _RunOutcome) -> None:
        host_required = any(self.host_steps(job) for job in self.settings.jobs)
        guest_required = any(self.guest_steps(job) for job in self.settings.jobs)
        if self.sync_nightly_stop():
            nightly_mac_guest.log("skipped before nightly work because MAC-QUIET.lock or the morning cutoff is active")
        else:
            if host_required:
                self._run_host_phase(guest_required)
            if guest_required and not self.sync_nightly_stop():
                self._run_guest_phase()
        if self.run_failures:
            outcome.result = 1

    def _run_host_phase(self, guest_required: bool) -> None:
        self.prepare_host()
        for branch in self.branches:
            if self.sync_nightly_stop():
                break
            self.active_job = branch
            self.write_status(f"running headless branch {branch}")
            nightly_mac_guest.log(f"starting exact commit {self.pins[branch]} for headless {branch}")
            for job in self.settings.jobs:
                steps = self.host_steps(job)
                if not steps:
                    continue
                if self.sync_nightly_stop():
                    nightly_mac_guest.log(f"skipped headless {job} for {branch}; nightly stop requested")
                    break
                self.run_host_job(branch, job, steps)
            if self.sync_nightly_stop():
                break
        if not guest_required or self.sync_nightly_stop():
            self.publish_host_runs()
            self.host_published = True

    def _run_guest_phase(self) -> None:
        self.vm.start(self.sync_quiet_lock)
        self.session = self.vm.session
        if self.host_work is not None and not self.host_published:
            self.publish_host_runs()
            self.host_published = True
        self.check_disk()
        tools = self._bootstrap_guest_tools()
        if tools is not None:
            self._run_guest_branches(tools)

    def _bootstrap_guest_tools(self) -> Optional[Dict[str, str]]:
        if self.sync_nightly_stop():
            nightly_mac_guest.log("stopped before guest staging because a nightly stop was requested")
            return None
        if self.vm.session is None:
            nightly_mac_guest.log("Tart startup did not produce a guest session")
            return None
        self.stage_inputs()
        if self.sync_nightly_stop():
            nightly_mac_guest.log("stopped before guest bootstrap because a nightly stop was requested")
            return None
        return self.run_bootstrap()

    def _run_guest_branches(self, tools: Dict[str, str]) -> None:
        self.reserve_host_run_names()
        for branch in self.branches:
            if self.sync_nightly_stop():
                break
            self.active_job = branch
            self.write_status(f"running branch {branch}")
            nightly_mac_guest.log(f"starting exact commit {self.pins[branch]} for {branch}")
            for job in self.settings.jobs:
                if self._run_guest_job(branch, job, tools):
                    break
            self.clean_branch_targets(branch)
            if self.sync_nightly_stop():
                break

    def _run_guest_job(self, branch: str, job: str, tools: Dict[str, str]) -> bool:
        """Run one guest job; True when a nightly stop means no further job runs for this branch."""
        steps = self.guest_steps(job)
        if not steps:
            return False
        if self.sync_nightly_stop():
            nightly_mac_guest.log(f"skipped guest {job} for {branch}; nightly stop requested")
            return True
        self.active_job = f"{branch} {job}"
        self.write_status("running")
        nightly_mac_guest.log(f"starting guest {job} for {branch}")
        command = self.guest_command(branch, job, tools)
        if self.sync_nightly_stop():
            nightly_mac_guest.log(f"skipped guest {job} for {branch}; stop requested before cell batch")
            return True
        code = self.vm.run_supervised(
            command, f"{nightly_mac_guest.branch_slug(branch)}-{job}", self.sync_quiet_lock,
        )
        if code:
            self.run_failures.append(f"{branch} {job}: exit {code}")
            nightly_mac_guest.log(f"{branch} {job} exited {code}; the other job remains required")
        try:
            self.export_runs(branch, job)
        except Exception as export_error:
            self.run_failures.append(f"{branch} {job}: result export failed")
            nightly_mac_guest.log(f"could not export {branch} {job} results yet: {export_error}")
        if self.sync_nightly_stop():
            nightly_mac_guest.log("not starting another guest job because a nightly stop was requested")
            return True
        return False

    def _run_teardown(self, outcome: _RunOutcome) -> None:
        blocked_signals = {signal.SIGTERM, signal.SIGINT, signal.SIGHUP}
        old_mask = signal.pthread_sigmask(signal.SIG_BLOCK, blocked_signals)
        try:
            self._finalize_teardown(outcome)
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, old_mask)

    def _finalize_teardown(self, outcome: _RunOutcome) -> None:
        self._terminate_start_process(outcome)
        self.vm.terminate_active()
        self._export_guest_runs(outcome)
        self._stop_guest_clone(outcome)
        self._publish_final_runs(outcome)
        self._write_final_status(outcome)
        self._release_lock_and_scratch(outcome)

    def _terminate_start_process(self, outcome: _RunOutcome) -> None:
        if not self.vm.terminate_start():
            nightly_mac_guest.log("could not terminate mac_vm.py start process before clone teardown")
            if outcome.error is None:
                outcome.error = nightly_mac_guest.NightlyError("mac_vm.py start process did not stop")
            outcome.result = 1

    def _export_guest_runs(self, outcome: _RunOutcome) -> None:
        if self.vm.session is None:
            return
        self.session = self.vm.session
        try:
            self.export_runs()
        except Exception as export_error:
            nightly_mac_guest.log(f"could not export guest run folders before stop: {export_error}")
            if outcome.error is None:
                outcome.error = export_error
                outcome.result = 1

    def _stop_guest_clone(self, outcome: _RunOutcome) -> None:
        if not self.vm.session_id:
            self.stop_ok = True
            return
        try:
            self.vm.stop()
            self.stop_ok = True
        except Exception as stop_error:
            nightly_mac_guest.log(f"failed to stop/delete Tart clone: {stop_error}")
            if outcome.error is None:
                outcome.error = stop_error
            outcome.result = 1

    def _publish_final_runs(self, outcome: _RunOutcome) -> None:
        if self.host_work is not None and not self.host_published:
            self._guarded_publish(self.publish_host_runs,
                                  "could not publish completed headless results", outcome)
        if self.stop_ok:
            self._guarded_publish(self.publish,
                                  "could not publish completed nightly run folders", outcome)

    def _guarded_publish(self, action, message: str, outcome: _RunOutcome) -> None:
        try:
            action()
        except Exception as error:
            nightly_mac_guest.log(f"{message}: {error}")
            if outcome.error is None:
                outcome.error = error
            outcome.result = 1

    def _release_lock_and_scratch(self, outcome: _RunOutcome) -> None:
        if self.owned_lock and (self.stop_ok or not self.vm.session_id):
            self.settings.status.unlink(missing_ok=True)
            try:
                self.settings.lock_dir.rmdir()
            except OSError:
                pass
        if self.stop_ok and self.published_ok and self.session is not None:
            self._remove_session_data()
        if self.host_work is not None:
            shutil.rmtree(self.host_work, ignore_errors=True)

    def _remove_session_data(self) -> None:
        share = Path(str(self.session["share"]))
        for name in ("input", "control", "results", "quiet"):
            try:
                nightly_mac_guest.make_writable_and_remove(share / name)
            except OSError as cleanup_error:
                nightly_mac_guest.log(f"could not remove session {name} data: {cleanup_error}")

    def _write_final_status(self, outcome: _RunOutcome) -> None:
        final_state = ("failed" if outcome.result else
                       "cutoff reached" if self.cutoff_reached_flag else "completed")
        try:
            self.write_status(final_state)
        except Exception as status_error:
            nightly_mac_guest.log(f"could not update nightly status: {status_error}")
            if outcome.error is None:
                outcome.error = status_error
            outcome.result = 1
