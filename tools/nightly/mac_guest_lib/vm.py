"""The Tart VM lifecycle: start, supervised guest commands, and teardown.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import signal
import subprocess
import time
import uuid
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple

import nightly_mac_guest

def load_vm_module(path: Path):
    spec = importlib.util.spec_from_file_location("nightly_mac_vm", str(path))
    if spec is None or spec.loader is None:
        raise nightly_mac_guest.NightlyError(f"cannot import mac_vm.py: {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module



def write_supervisor(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "#!/bin/bash\n"
        "set -uo pipefail\n"
        "log=$1\nstatus=$2\nshift 2\nchild=\n"
        "write_status() { local temporary=\"$status.tmp.$$\"; "
        "printf '%s\\n' \"$1\" >\"$temporary\"; mv -f \"$temporary\" \"$status\"; }\n"
        "stop_child() {\n"
        "  trap - HUP INT TERM\n"
        "  local code=143\n"
        "  if [ -n \"$child\" ]; then\n"
        "    kill -TERM \"$child\" 2>/dev/null || true\n"
        "    wait \"$child\"; code=$?\n"
        "  fi\n"
        "  write_status \"$code\"\n"
        "  exit 0\n"
        "}\n"
        "trap stop_child HUP INT TERM\n"
        "\"$@\" >\"$log\" 2>&1 &\n"
        "child=$!\n"
        "wait \"$child\"; code=$?\n"
        "write_status \"$code\"\n"
        "exit 0\n",
        encoding="utf-8",
    )
    path.chmod(0o444)



class TartVM:
    def __init__(self, settings: nightly_mac_guest.Settings, disk_check: Callable[[], int]):
        self.settings = settings
        self.disk_check = disk_check
        self.module = None
        self.session: Optional[Dict[str, Any]] = None
        self.session_id: Optional[str] = None
        self.vm_name: Optional[str] = None
        self.start_process: Optional[subprocess.Popen] = None
        self.active_pid_file: Optional[str] = None
        self.active_status_file: Optional[str] = None
        self.supervisor_path: Optional[Path] = None

    def start(
        self, quiet_lock_check: Optional[Callable[[], bool]] = None
    ) -> Optional[Dict[str, Any]]:
        module = nightly_mac_guest.load_vm_module(self.settings.vm_tool)
        self.module = module
        session_id = f"nightly-{uuid.uuid4().hex[:12]}"
        self.session_id = session_id
        self.vm_name = module.VM_PREFIX + session_id
        command = self._start_command(session_id)
        nightly_mac_guest.log(f"starting Tart clone from {self.settings.base} ({nightly_mac_guest.VM_CPUS} CPU, "
            f"{nightly_mac_guest.VM_MEMORY_MB // 1024} GiB RAM, {nightly_mac_guest.VM_DISK_GB} GB disk)")
        process = self._spawn_start_process(command)
        stdout, stderr, floor_error = self._wait_start_process(process, quiet_lock_check)
        if stdout is None:
            return None
        self.start_process = None
        if process.returncode:
            detail = (stderr or stdout or "").strip()
            raise nightly_mac_guest.NightlyError(f"mac_vm.py start failed ({process.returncode}): {detail}")
        result = self._parse_start_result(stdout, session_id, module, floor_error)
        if not isinstance(self.session, dict):
            raise nightly_mac_guest.NightlyError("mac_vm.py session has an invalid type")
        required = ("id", "vm", "ip", "guest_home", "share")
        absent = [name for name in required if not self.session.get(name)]
        if absent:
            raise nightly_mac_guest.NightlyError("mac_vm.py session is missing: " + ", ".join(absent))
        if self.session["vm"] != self.vm_name:
            raise nightly_mac_guest.NightlyError("mac_vm.py returned a different clone name")
        if floor_error:
            raise nightly_mac_guest.DiskFloorError(floor_error)
        self.disk_check()
        nightly_mac_guest.log(f"started {result['vm']} ({result['id']}) at {result['ip']}")
        return self.session

    def _start_command(self, session_id: str) -> List[str]:
        return [
            self.settings.python, str(self.settings.vm_tool), "start", "--name", "nightly",
            "--session-id", session_id,
            "--cpu", str(nightly_mac_guest.VM_CPUS), "--memory", str(nightly_mac_guest.VM_MEMORY_MB), "--disk-size", str(nightly_mac_guest.VM_DISK_GB),
            "--base", self.settings.base, "--skip-tcc-bootstrap",
        ]

    def _spawn_start_process(self, command: List[str]) -> subprocess.Popen:
        blocked_signals = {signal.SIGTERM, signal.SIGINT, signal.SIGHUP}
        old_mask = signal.pthread_sigmask(signal.SIG_BLOCK, blocked_signals)
        extra_forwards = getattr(self.settings, "extra_forwards", "")
        popen_kwargs: Dict[str, Any] = {
            "stdout": subprocess.PIPE,
            "stderr": subprocess.PIPE,
            "text": True,
            "start_new_session": True,
            # Exec preserves the mask, so clear it for the helper and its children.
            "preexec_fn": lambda: signal.pthread_sigmask(
                signal.SIG_SETMASK, set()
            ),
        }
        if extra_forwards:
            start_env = os.environ.copy()
            start_env["NIGHTLY_MAC_EXTRA_FORWARDS"] = extra_forwards
            popen_kwargs["env"] = start_env
        try:
            process = subprocess.Popen(command, **popen_kwargs)
            self.start_process = process
        except BaseException:
            self.session_id = None
            self.vm_name = None
            raise
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, old_mask)
        return process

    def _wait_start_process(self, process: subprocess.Popen,
                            quiet_lock_check: Optional[Callable[[], bool]]
                            ) -> Tuple[Optional[str], str, Optional[str]]:
        floor_error: Optional[str] = None
        while True:
            try:
                stdout, stderr = process.communicate(timeout=5)
                return stdout, stderr, floor_error
            except subprocess.TimeoutExpired:
                pass
            stopped = self._handle_start_timeout(quiet_lock_check)
            if stopped is not None:
                return stopped
            floor_error = self._watch_disk_during_start(floor_error)

    def _handle_start_timeout(self, quiet_lock_check: Optional[Callable[[], bool]]):
        if quiet_lock_check is None or not quiet_lock_check():
            return None
        nightly_mac_guest.log("stopping mac_vm.py start because MAC-QUIET.lock appeared")
        if not self.terminate_start():
            raise nightly_mac_guest.NightlyError(
                "mac_vm.py start process did not stop after MAC-QUIET.lock appeared"
            )
        return None, "", None

    def _watch_disk_during_start(self, floor_error: Optional[str]) -> Optional[str]:
        try:
            self.disk_check()
        except nightly_mac_guest.DiskFloorError as error:
            nightly_mac_guest.log(str(error) + "; waiting for Tart start to return so the clone can be stopped")
            return str(error)
        return floor_error

    def _parse_start_result(self, stdout: str, session_id: str, module,
                            floor_error: Optional[str]) -> Dict[str, Any]:
        try:
            result = json.loads(stdout)
            if not isinstance(result, dict):
                raise TypeError("start result is not an object")
            if result.get("id") != session_id:
                raise ValueError("start result has a different session ID")
            self.session = module.load_session(session_id)
        except (ValueError, TypeError, KeyError, AttributeError, OSError) as error:
            if floor_error:
                raise nightly_mac_guest.DiskFloorError(floor_error) from error
            raise nightly_mac_guest.NightlyError(f"mac_vm.py returned an invalid session: {error}") from error
        return result

    def terminate_start(self) -> bool:
        process = self.start_process
        if process is None:
            return True
        self._signal_start_group(process)
        if not self._await_start_stop(process):
            return False
        self.start_process = None
        nightly_mac_guest.log("stopped mac_vm.py start process group")
        return True

    def _signal_start_group(self, process: subprocess.Popen) -> None:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        except OSError as error:
            nightly_mac_guest.log(f"could not signal mac_vm.py start process group: {error}")

    def _await_start_stop(self, process: subprocess.Popen) -> bool:
        try:
            process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            return self._force_kill_start(process)
        except OSError as error:
            nightly_mac_guest.log(f"could not wait for mac_vm.py start process: {error}")
            return False
        return True

    def _force_kill_start(self, process: subprocess.Popen) -> bool:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        except OSError as error:
            nightly_mac_guest.log(f"could not kill mac_vm.py start process group: {error}")
            self._kill_start_process(process)
        try:
            process.wait(timeout=15)
        except (OSError, subprocess.TimeoutExpired) as error:
            nightly_mac_guest.log(f"mac_vm.py start process did not stop: {error}")
            return False
        return True

    def _kill_start_process(self, process: subprocess.Popen) -> None:
        try:
            process.kill()
        except OSError:
            pass

    def guest_sh(self, command: str, *, timeout: float = 45) -> str:
        if self.module is None or self.session is None:
            raise nightly_mac_guest.NightlyError("Tart session is not available")
        return self.module.guest_sh(self.session, command, timeout=timeout, check=True)

    def run_supervised(self, command: Sequence[str], key: str,
                       progress: Callable[[], bool]) -> int:
        if self.session is None or self.supervisor_path is None:
            raise nightly_mac_guest.NightlyError("Tart session is not ready for a guest command")
        paths = self._supervised_paths(key)
        self.guest_sh(self._supervised_launch_command(paths, command))
        self.active_pid_file = paths["pid"]
        self.active_status_file = paths["status"]
        last_line = 0
        disk_abort: Optional[str] = None
        while True:
            disk_abort = self._check_disk_abort(disk_abort)
            progress()
            state = self.guest_sh(self._supervised_state_command(paths, last_line))
            done = state.startswith("__DONE__")
            lines = self._supervised_body_lines(state, done)
            code = self._supervised_exit_code(state, lines) if done else 0
            last_line, lines = self._advance_log_cursor(lines, last_line)
            output = "\n".join(lines).strip()
            if output:
                nightly_mac_guest.log(output)
            if done:
                self.active_pid_file = None
                self.active_status_file = None
                if disk_abort:
                    raise nightly_mac_guest.DiskFloorError(disk_abort)
                return code
            time.sleep(5)

    def _supervised_paths(self, key: str) -> Dict[str, str]:
        guest_home = str(self.session["guest_home"])
        run_root = f"{guest_home}/nightly-control"
        logs = f"{nightly_mac_guest.GUEST_SHARE}/logs"
        statuses = f"{run_root}/status"
        pidfiles = f"{run_root}/pids"
        return {
            "logs": logs, "statuses": statuses, "pidfiles": pidfiles,
            "log": f"{logs}/{key}.log",
            "status": f"{statuses}/{key}.status",
            "pid": f"{pidfiles}/{key}.pid",
            "supervisor": f"{nightly_mac_guest.GUEST_SHARE}/control/supervisor.sh",
        }

    def _supervised_launch_command(self, paths: Dict[str, str],
                                   command: Sequence[str]) -> str:
        directories = " ".join(nightly_mac_guest.shell_quote(path)
                               for path in (paths["logs"], paths["statuses"], paths["pidfiles"]))
        stale = " ".join(nightly_mac_guest.shell_quote(path)
                         for path in (paths["status"], paths["pid"]))
        log_args = " ".join(nightly_mac_guest.shell_quote(path)
                            for path in (paths["log"], paths["status"]))
        command_args = " ".join(nightly_mac_guest.shell_quote(arg) for arg in command)
        return ("mkdir -p " + directories +
                " && rm -f " + stale +
                " && (nohup /bin/bash " + nightly_mac_guest.shell_quote(paths["supervisor"]) + " " +
                log_args + " " + command_args +
                " </dev/null >/dev/null 2>&1 & echo $! > " + nightly_mac_guest.shell_quote(paths["pid"]) + ")")

    def _supervised_state_command(self, paths: Dict[str, str], last_line: int) -> str:
        return (
            "if [ -f " + nightly_mac_guest.shell_quote(paths["status"]) + " ]; then printf '__DONE__'; "
            "cat " + nightly_mac_guest.shell_quote(paths["status"]) + "; printf '\\n'; "
            "else printf '__RUNNING__\\n'; fi; "
            "line_count=$(wc -l < " + nightly_mac_guest.shell_quote(paths["log"]) +
            " 2>/dev/null | tr -d '[:space:]'); line_count=${line_count:-0}; "
            "tail -n +" + str(last_line + 1) + " " + nightly_mac_guest.shell_quote(paths["log"]) +
            " 2>/dev/null || true; "
            "printf '\\n__NIGHTLY_LINE_COUNT__=%s\\n' \"$line_count\""
        )

    def _supervised_body_lines(self, state: str, done: bool) -> List[str]:
        body = state[len("__DONE__"):] if done else state[len("__RUNNING__"):]
        return body.splitlines()

    def _supervised_exit_code(self, state: str, lines: List[str]) -> int:
        try:
            return int(lines.pop(0))
        except (ValueError, IndexError) as error:
            raise nightly_mac_guest.NightlyError(f"guest task wrote invalid status: {state!r}") from error

    def _check_disk_abort(self, disk_abort: Optional[str]) -> Optional[str]:
        if disk_abort is not None:
            return disk_abort
        try:
            self.disk_check()
        except nightly_mac_guest.DiskFloorError as error:
            return self._handle_disk_floor(str(error))
        return None

    def _handle_disk_floor(self, disk_abort: str) -> str:
        nightly_mac_guest.log(disk_abort + "; stopping the active guest task")
        terminated = self.terminate_active()
        if not terminated:
            raise nightly_mac_guest.DiskFloorError(disk_abort)
        return disk_abort

    def _advance_log_cursor(self, lines: List[str], last_line: int) -> Tuple[int, List[str]]:
        marker = re.compile(r"__NIGHTLY_LINE_COUNT__=(\d+)$")
        if lines and (match := marker.fullmatch(lines[-1].strip())):
            line_count = int(match.group(1))
            if line_count < last_line:
                nightly_mac_guest.log("guest log was truncated; restarting its cursor")
                last_line = 0
            else:
                last_line = line_count
            lines.pop()
        return last_line, lines

    def _poll_status_file_done(self) -> bool:
        """Poll the guest for the active task's status file for up to 120 seconds."""
        if not self.active_status_file:
            return False
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            state = self.guest_sh(
                "if [ -f " + nightly_mac_guest.shell_quote(self.active_status_file) + " ]; then echo done; "
                "else echo running; fi"
            )
            if state.strip() == "done":
                return True
            time.sleep(5)
        return False

    def terminate_active(self) -> bool:
        if self.session is None or not self.active_pid_file:
            return True
        pid_file = self.active_pid_file
        completed = False
        try:
            self.guest_sh(
                "if [ -f " + nightly_mac_guest.shell_quote(pid_file) + " ]; then kill -TERM "
                "$(cat " + nightly_mac_guest.shell_quote(pid_file) + ") 2>/dev/null || true; fi"
            )
            completed = self._poll_status_file_done()
        except Exception as error:
            nightly_mac_guest.log(f"could not stop the guest supervisor cleanly: {error}")
        self.active_pid_file = None
        self.active_status_file = None
        if completed:
            return True
        nightly_mac_guest.log("guest supervisor did not stop within 120 seconds")
        return False

    def stop(self) -> None:
        if not self.session_id:
            return
        command = [self.settings.python, str(self.settings.vm_tool), "stop", self.session_id]
        result = nightly_mac_guest.run_command(command, check=False, timeout=150)
        if result.returncode:
            detail = (result.stderr or result.stdout or "").strip()
            raise nightly_mac_guest.NightlyError(f"mac_vm.py stop failed for {self.session_id}: {detail}")
        nightly_mac_guest.log(f"stopped and deleted Tart clone {self.session_id}")
        self.session = None
        self.session_id = None
        self.vm_name = None
        self.start_process = None
