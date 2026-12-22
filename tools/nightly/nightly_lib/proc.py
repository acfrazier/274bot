"""Logging, time, cutoffs, process groups and the quiet-lock gate.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
class QuietLockError(RuntimeError):
    """A MAC-QUIET lock stopped non-cell work before it could overlap a measurement."""


def note_quiet_lock() -> str | None:
    if run_nightly.QUIET_LOCK is not None and run_nightly.QUIET_LOCK.exists() and run_nightly._quiet_lock_reason is None:
        run_nightly._quiet_lock_reason = f"MAC-QUIET.lock appeared at {run_nightly.QUIET_LOCK}"
        run_nightly.log(f"{run_nightly._quiet_lock_reason}; no new cells will start and active cells will stop")
    return run_nightly._quiet_lock_reason


QUESTER_PATH_PREFIX = "quester_path_"
QUESTER_DEDICATED_PATHS = frozenset({"cook", "sheep", "runemysteries", "romeojuliet"})


def quester_path_id(cell: str) -> str | None:
    """The bundled Path id encoded by a synthetic `quester_path_<id>` cell, else None."""
    if cell.startswith(QUESTER_PATH_PREFIX) and len(cell) > len(QUESTER_PATH_PREFIX):
        return cell[len(QUESTER_PATH_PREFIX):]
    return None


def live_cell_name(cell: str) -> str:
    """The `--live script_<name>` target and receipt scenario name for a cell."""
    return "quester_path" if quester_path_id(cell) is not None else cell


def _is_partner_quest(paths_dir: Path, filename: object) -> bool:
    """True when a bundled quest Path JSON declares a two-account partner section."""
    if not isinstance(filename, str):
        return False
    doc_path = paths_dir / filename
    if not doc_path.is_file():
        return False
    doc = run_nightly.json.loads(doc_path.read_text(encoding="utf-8"))
    return isinstance(doc, dict) and bool(doc.get("partner"))


def discover_quester_path_cells(tree: Path) -> list[str]:
    """All solo authored 289 quest Paths in index.json as `quester_path_<id>` cells."""
    paths_dir = tree / "crates" / "script" / "paths" / "289"
    index_path = paths_dir / "index.json"
    if not index_path.is_file():
        return []
    index = run_nightly.json.loads(index_path.read_text(encoding="utf-8"))
    cells: list[str] = []
    for row in index.get("paths", ()):
        if not isinstance(row, dict) or row.get("unavailable"):
            continue
        quest_id = row.get("id")
        if not isinstance(quest_id, str) or quest_id in QUESTER_DEDICATED_PATHS:
            continue
        if _is_partner_quest(paths_dir, row.get("file")):
            continue
        cells.append(f"{QUESTER_PATH_PREFIX}{quest_id}")
    return cells


def unified_quests() -> bool:
    return run_nightly.REVISION == "289" and run_nightly.INCLUDE_QUESTS


def extend_quest_cells(cells: list[str], tree: Path) -> list[str]:
    """Add the solo Paths to revision 289's unified main or explicit quest run."""
    out = list(cells)
    if run_nightly.REVISION != "289" or (run_nightly.JOB == "main" and not unified_quests()):
        return out
    seen = set(out)
    for path_cell in run_nightly.discover_quester_path_cells(tree):
        if path_cell not in seen:
            out.append(path_cell)
            seen.add(path_cell)
    return out


def select_job_cells(cells: list[str], only: list[str] | None, job: str) -> list[str]:
    """Intersect the operator's selection with this job in catalog order."""
    if job not in ("main", "quest"):
        raise ValueError(f"nightly job must be main or quest, got {job!r}")
    selected = cells if only is None else [cell for cell in cells if cell in only]
    if job == "main" and unified_quests():
        return selected
    quest_job = job == "quest"
    return [cell for cell in selected if cell.startswith("quester_") == quest_job]


def isolated_command(cmd: list[str]) -> list[str]:
    """Run Cargo and frontend commands through the configured isolated-HOME wrapper."""
    if run_nightly.ISOHOME:
        return [run_nightly.ISOHOME, *cmd]
    return cmd


def log(message: str) -> None:
    print(f"{run_nightly.now().isoformat(timespec='seconds')} {message}", flush=True)


def now() -> dt.datetime:
    return run_nightly.dt.datetime.now(run_nightly.TIMEZONE) if run_nightly.TIMEZONE else run_nightly.dt.datetime.now().astimezone()


def cutoff_reached(moment: dt.datetime | None = None) -> bool:
    """Whether the configured local wall-clock cutoff has passed."""
    if run_nightly.CUTOFF_AT is None:
        return False
    current = moment or run_nightly.now()
    return current.astimezone(run_nightly.CUTOFF_AT.tzinfo) >= run_nightly.CUTOFF_AT


def now_iso() -> str:
    return run_nightly.now().isoformat(timespec="seconds")


def kill_tree(pid: int, proc: subprocess.Popen | None = None) -> None:
    """Stop a recorded child and everything it started (POSIX: its process group)."""
    if run_nightly.IS_WINDOWS:
        run_nightly.subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], stdout=run_nightly.subprocess.DEVNULL,
                       stderr=run_nightly.subprocess.DEVNULL, check=False)
        return
    try:
        run_nightly.os.killpg(pid, run_nightly.signal.SIGTERM)
        try:
            if proc is not None:
                proc.wait(15)
        except run_nightly.subprocess.TimeoutExpired:
            run_nightly.os.killpg(pid, run_nightly.signal.SIGKILL)
            proc.wait()
    except ProcessLookupError:
        pass


def _signal_recorded_group(pid: int, sig: int, proc: subprocess.Popen | None) -> bool:
    """Signal a recorded child group, returning false if the group is absent."""
    try:
        run_nightly.os.killpg(pid, sig)
    except ProcessLookupError:
        return False
    except PermissionError as error:
        # macOS kill(2) can return EPERM if any group member cannot be signaled.
        if error.errno != run_nightly.errno.EPERM or proc is None or proc.poll() is None:
            raise
        run_nightly.log(f"killpg({pid}) returned EPERM after the recorded child exited: {error}")
    return True


def stop_cell_process(pid: int, proc: subprocess.Popen | None = None) -> None:
    """Stop only a recorded live-cell process group after MAC-QUIET appears."""
    with run_nightly._children_lock:
        recorded = pid in run_nightly._children
    if not recorded:
        return
    if run_nightly.IS_WINDOWS:
        run_nightly.kill_tree(pid, proc)
        return
    if not run_nightly._signal_recorded_group(pid, run_nightly.signal.SIGTERM, proc):
        return
    if proc is not None:
        try:
            proc.wait(timeout=1)
        except run_nightly.subprocess.TimeoutExpired:
            pass
    run_nightly._signal_recorded_group(pid, run_nightly.signal.SIGKILL, proc)
    if proc is not None:
        proc.wait()


def popen_group(cmd: list[str], **kwargs) -> subprocess.Popen:
    """Start a child in its own process group so kill_tree reaches its descendants."""
    if run_nightly.IS_WINDOWS:
        kwargs["creationflags"] = kwargs.get("creationflags", 0) | run_nightly.CREATE_NEW_PROCESS_GROUP | run_nightly.CREATE_NO_WINDOW
    else:
        kwargs["start_new_session"] = True
    return run_nightly.subprocess.Popen(cmd, **kwargs)


def track(pid: int, kill: Callable[[], None]) -> None:
    with run_nightly._children_lock:
        run_nightly._children[pid] = kill


def untrack(pid: int) -> None:
    with run_nightly._children_lock:
        run_nightly._children.pop(pid, None)


def run(cmd: list[str], cwd: Path | None = None, *, env: dict | None = None,
        log_to: Path | None = None, check: bool = True, timeout: float | None = None,
        quiet_sensitive: bool = True) -> subprocess.CompletedProcess:
    """Run a command; stop non-cell work if a Mac timing lock appears."""
    if cmd and run_nightly.Path(cmd[0]).name == "cargo":
        cmd = run_nightly.isolated_command(cmd)
    if log_to is None:
        return run_nightly.subprocess.run(cmd, cwd=cwd, env=env, check=check, text=True, encoding="utf-8",
                              errors="replace", stdout=run_nightly.subprocess.PIPE, stderr=run_nightly.subprocess.STDOUT,
                              timeout=timeout)
    if quiet_sensitive and run_nightly.note_quiet_lock():
        raise run_nightly.QuietLockError(run_nightly._quiet_lock_reason)
    with log_to.open("a", encoding="utf-8") as out:
        out.write(f"$ {' '.join(cmd)}\n")
        out.flush()
        proc = run_nightly.popen_group(cmd, cwd=cwd, env=env, stdin=run_nightly.subprocess.DEVNULL, stdout=out,
                           stderr=run_nightly.subprocess.STDOUT)
        run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
        started = run_nightly.time.monotonic()
        try:
            _wait_for_proc(proc, cmd, timeout, started, quiet_sensitive)
        finally:
            run_nightly.untrack(proc.pid)
    if check and proc.returncode:
        raise run_nightly.subprocess.CalledProcessError(proc.returncode, cmd)
    return run_nightly.subprocess.CompletedProcess(cmd, proc.returncode)


def _wait_for_proc(proc, cmd: list, timeout, started: float, quiet_sensitive: bool) -> None:
    """Poll the child until it exits, its timeout fires, or a quiet lock appears."""
    while True:
        wait_s = 5.0 if timeout is None else min(5.0, timeout - (run_nightly.time.monotonic() - started))
        if wait_s <= 0:
            run_nightly.kill_tree(proc.pid, proc)
            proc.wait()
            raise run_nightly.subprocess.TimeoutExpired(cmd, timeout)
        try:
            proc.wait(timeout=wait_s)
            return
        except run_nightly.subprocess.TimeoutExpired:
            _handle_wait_timeout(proc, cmd, timeout, started, quiet_sensitive)


def _handle_wait_timeout(proc, cmd: list, timeout, started: float, quiet_sensitive: bool) -> None:
    """After a wait timeout, raise for a quiet lock or the overall timeout; else let polling retry."""
    if quiet_sensitive and run_nightly.note_quiet_lock():
        run_nightly.kill_tree(proc.pid, proc)
        proc.wait()
        raise run_nightly.QuietLockError(run_nightly._quiet_lock_reason)
    if timeout is not None and run_nightly.time.monotonic() - started >= timeout:
        run_nightly.kill_tree(proc.pid, proc)
        proc.wait()
        raise run_nightly.subprocess.TimeoutExpired(cmd, timeout)


def git_cmd(*args: str) -> list[str]:
    # Anonymous only: never consult or store credentials.
    return ["git", "-c", "credential.helper=", *args]


def git_env() -> dict:
    return dict(run_nightly.os.environ, GIT_TERMINAL_PROMPT="0", GCM_INTERACTIVE="never")


def on_signal(signum, _frame) -> None:
    run_nightly.log(f"signal {signum}: stopping cells")
    run_nightly._stop.set()
    with run_nightly._children_lock:
        kills = list(run_nightly._children.values())
    for kill in kills:
        kill()


def take_lock():
    lock = open(run_nightly.ROOT / ".nightly.lock", "w")
    try:
        if run_nightly.IS_WINDOWS:
            run_nightly.msvcrt.locking(lock.fileno(), run_nightly.msvcrt.LK_NBLCK, 1)
        else:
            run_nightly.fcntl.flock(lock, run_nightly.fcntl.LOCK_EX | run_nightly.fcntl.LOCK_NB)
    except OSError:
        return None
    return lock
