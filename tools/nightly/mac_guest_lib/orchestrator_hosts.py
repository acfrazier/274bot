"""Headless host jobs for the nightly controller: job execution, run
reservation/export, and publication of host run archives.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import json
import os
import re
import selectors
import signal
import subprocess
from pathlib import Path
from typing import Dict, List, Optional, Sequence

import nightly_mac_guest


def terminate_host_process(process) -> None:
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        _force_kill_host_process(process)


def _force_kill_host_process(process) -> None:
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait()


class HostJobsMixin:
    def run_host_job(self, branch: str, job: str, steps: Sequence[str]) -> int:
        if self.cutoff_reached() or self.sync_quiet_lock():
            return 0
        self.active_job = f"{branch} {job} headless"
        self.write_status("running headless job")
        self.check_disk()
        nightly_mac_guest.log(f"starting headless host steps {','.join(steps)} for {branch} {job}")
        code = self._dispatch_host_job(branch, job, steps)
        self.check_disk()
        if code:
            self.run_failures.append(f"{branch} {job} headless: exit {code}")
            nightly_mac_guest.log(f"{branch} {job} headless host steps exited {code}")
        return code

    def _dispatch_host_job(self, branch: str, job: str, steps: Sequence[str]) -> int:
        if self.host_job_runner is not None:
            return self.host_job_runner(branch, job, steps)
        if self.host_tools is None or self.host_input_root is None or self.host_work is None:
            raise nightly_mac_guest.NightlyError("headless host dependencies are not ready")
        command = self._host_job_command(branch, job)
        env = self.job_environment(branch, job, self.host_tools, host=True, steps=steps)
        return self.run_host_process(command, env, f"{nightly_mac_guest.branch_slug(branch)}-{job}")

    def _host_job_command(self, branch: str, job: str) -> List[str]:
        paths = self.host_paths()
        command = [
            self.host_tools["python"], "-u",
            f"{paths['runner']}/tools/nightly/run_nightly.py", "--branch", branch,
        ]
        if self.settings.lanes is not None:
            command.extend(["--lanes", self.settings.lanes])
        if self.settings.cells is not None:
            command.extend(["--cells", self.settings.cells])
        return command

    def run_host_process(self, command: Sequence[str], env: Dict[str, str], label: str) -> int:
        if self.host_work is None:
            raise nightly_mac_guest.NightlyError("headless host workspace is not ready")
        log_path = self.host_work / f"{label}.log"
        process = subprocess.Popen(
            list(command), cwd=str(self.host_work), env=env, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, bufsize=0, start_new_session=True,
        )
        selector = selectors.DefaultSelector()
        pending = bytearray()
        try:
            assert process.stdout is not None
            selector.register(process.stdout, selectors.EVENT_READ)
            with log_path.open("wb") as output:
                self._pump_host_output(process, selector, output, pending)
            return process.wait()
        except BaseException:
            terminate_host_process(process)
            raise
        finally:
            selector.close()
            if process.stdout is not None:
                process.stdout.close()

    def _pump_host_output(self, process, selector, output, pending: bytearray) -> None:
        while selector.get_map() or process.poll() is None:
            self.check_disk()
            self.sync_nightly_stop()
            for key, _mask in selector.select(timeout=5):
                chunk = os.read(key.fileobj.fileno(), 65536)
                if not chunk:
                    selector.unregister(key.fileobj)
                    continue
                output.write(chunk)
                output.flush()
                pending.extend(chunk)
                self._drain_host_lines(pending)
        if pending:
            nightly_mac_guest.log("host: " + pending.decode("utf-8", "replace"))

    def _drain_host_lines(self, pending: bytearray) -> None:
        while b"\n" in pending:
            line, _, rest = pending.partition(b"\n")
            pending[:] = rest
            nightly_mac_guest.log("host: " + line.decode("utf-8", "replace"))

    def export_runs(self, branch: Optional[str] = None, job: Optional[str] = None) -> None:
        if self.vm.session is None or self.input_root is None:
            # Nothing was staged (for example a quiet-lock skip right after the
            # start), so the guest ran nothing and has no run folders to export.
            return
        paths = self.input_paths()
        python = self._guest_python(paths)
        self.remove_host_run_reservations(branch, job)
        self.vm.guest_sh(self._export_runs_command(paths, python))

    def _guest_python(self, paths: Dict[str, str]) -> str:
        python = "/usr/bin/python3"
        toolchains = f"{paths['guest_root']}/toolchains.json"
        try:
            raw = self.vm.guest_sh("cat " + nightly_mac_guest.shell_quote(toolchains))
            tools = json.loads(raw)
            python = tools.get("python", python)
        except Exception:
            pass
        return python

    def _export_runs_command(self, paths: Dict[str, str], python: str) -> str:
        return (
            "mkdir -p " + nightly_mac_guest.shell_quote(paths["outbox"]) + " && if [ -d " +
            nightly_mac_guest.shell_quote(f"{paths['guest_root']}/runs") + " ]; then " + nightly_mac_guest.shell_quote(python) + " " +
            nightly_mac_guest.shell_quote(paths["script"]) + " --export-runs " +
            nightly_mac_guest.shell_quote(f"{paths['guest_root']}/runs") + " " + nightly_mac_guest.shell_quote(paths["outbox"]) + "; fi"
        )

    def reserve_host_run_names(self) -> None:
        if self.host_root is None or self.vm.session is None:
            return
        host_runs = self.host_root / "runs"
        if not host_runs.is_dir():
            return
        self.host_run_names = [
            child.name for child in sorted(host_runs.iterdir(), key=lambda path: path.name)
            if child.is_dir() and not child.is_symlink()
            and (child / "summary.json").is_file() and (child / "DONE").is_file()
        ]
        if not self.host_run_names:
            return
        guest_runs = Path(str(self.vm.session["guest_home"])) / "nightly" / "runs"
        reservations = " ".join(nightly_mac_guest.shell_quote(str(guest_runs / name)) for name in self.host_run_names)
        self.vm.guest_sh("mkdir -p " + nightly_mac_guest.shell_quote(str(guest_runs)) + " && mkdir -p " + reservations)

    def remove_host_run_reservations(self, branch: Optional[str] = None,
                                     job: Optional[str] = None) -> None:
        if not self.host_run_names or self.vm.session is None:
            return
        removing = self._reservations_to_remove(branch, job)
        if not removing:
            return
        guest_runs = Path(str(self.vm.session["guest_home"])) / "nightly" / "runs"
        reservations = " ".join(nightly_mac_guest.shell_quote(str(guest_runs / name)) for name in removing)
        self.vm.guest_sh(
            "for path in " + reservations + "; do rmdir -- \"$path\" 2>/dev/null || true; done"
        )
        self.host_run_names = [name for name in self.host_run_names if name not in removing]

    def _reservations_to_remove(self, branch: Optional[str], job: Optional[str]) -> List[str]:
        if branch is None or job is None:
            return self.host_run_names
        commit = self.pins.get(branch, "")
        suffix = "-mac" if job == "main" else "-mac-quest"
        pattern = re.compile(
            rf"^\d{{4}}-\d{{2}}-\d{{2}}-{re.escape(nightly_mac_guest.branch_slug(branch))}-"
            rf"{re.escape(commit[:9])}{re.escape(suffix)}(?:-r[1-9]\d*)?$"
        )
        return [name for name in self.host_run_names if pattern.fullmatch(name)]

    def publish_host_runs(self) -> List[Path]:
        if self.host_published or self.host_work is None or self.host_root is None:
            return []
        if self.host_tools is None or self.host_input_root is None:
            raise nightly_mac_guest.NightlyError("headless host output cannot be exported before bootstrap")
        if not (self.host_root / "runs").is_dir():
            self.host_published = True
            return []
        paths = self.host_paths()
        outbox = Path(paths["outbox"])
        command = [
            self.host_tools["python"], paths["script"], "--export-runs",
            str(self.host_root / "runs"), str(outbox),
        ]
        env = self._host_export_environment(paths)
        exported = subprocess.run(command, cwd=str(self.host_work), env=env, check=False,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if exported.stdout:
            for line in exported.stdout.splitlines():
                nightly_mac_guest.log("host export: " + line)
        if exported.returncode:
            raise nightly_mac_guest.NightlyError(f"headless host result export failed with exit {exported.returncode}")
        published = nightly_mac_guest.publish_archives(
            outbox, self.settings.runs, self.check_disk, self.settings.min_free_bytes
        )
        self.host_published = True
        self.published_ok = True
        if not published:
            nightly_mac_guest.log("no completed headless host run folders were available to copy")
        return published

    def _host_export_environment(self, paths: Dict[str, str]) -> Dict[str, str]:
        env = os.environ.copy()
        env.update({
            "HOME": self.host_tools["home"],
            "TMPDIR": self.host_tools["tmp"],
            "PATH": os.pathsep.join((self.host_tools["node_bin"],
                                     str(Path(self.host_tools["cargo_home"]) / "bin"),
                                     str(Path(paths["tools_root"]) / "bin"),
                                     "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin")),
        })
        return env

    def clean_branch_targets(self, branch: str) -> None:
        if self.vm.session is None:
            return
        root = Path(str(self.vm.session["guest_home"])) / "nightly"
        slug = nightly_mac_guest.branch_slug(branch)
        targets = [root / "target" / slug, root / "target" / f"{slug}-ci",
                   root / "trees" / slug]
        command = "rm -rf -- " + " ".join(nightly_mac_guest.shell_quote(str(path)) for path in targets)
        self.vm.guest_sh(command)

    def publish(self) -> None:
        published: List[Path] = []
        if self.host_work is not None and not self.host_published:
            published.extend(self.publish_host_runs())
        if self.session is not None:
            outbox = Path(str(self.session["share"])) / "results"
            self.check_disk()
            published.extend(nightly_mac_guest.publish_archives(
                outbox, self.settings.runs, self.check_disk, self.settings.min_free_bytes
            ))
            self.published_ok = True
        if not published:
            nightly_mac_guest.log("no completed run folders were available to copy")