"""Cell environments and the tui/panel command runners.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def private_dirs(home: Path, tmp: Path) -> dict:
    env = {"HOME": str(home), "TMPDIR": str(tmp)}
    if run_nightly.IS_WINDOWS:
        roaming, local = home / "AppData" / "Roaming", home / "AppData" / "Local"
        roaming.mkdir(parents=True, exist_ok=True)
        local.mkdir(parents=True, exist_ok=True)
        env.update(USERPROFILE=str(home), APPDATA=str(roaming), LOCALAPPDATA=str(local),
                   TEMP=str(tmp), TMP=str(tmp))
    return env


def base_env() -> dict:
    env = {"PATH": run_nightly.os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin")}
    quiet_lock = run_nightly.os.environ.get("NIGHTLY_QUIET_LOCK")
    if quiet_lock:
        env["NIGHTLY_QUIET_LOCK"] = quiet_lock
    if run_nightly.IS_WINDOWS:
        upper = {key.upper(): value for key, value in run_nightly.os.environ.items()}
        env.update({key: upper[key] for key in run_nightly.WINDOWS_SYSTEM_ENV if key in upper})
    return env


def launch_profile() -> str:
    """Built-in profile name passed to --profile (avoids legacy servers.json)."""
    if not run_nightly.IS_WINDOWS and run_nightly.JOB == "quest" and run_nightly.PROFILE == "local-289q":
        return f"local-{run_nightly.REVISION}"
    return run_nightly.PROFILE


def cell_env(home: Path, tmp: Path, evidence: Path, cell: str, prefix: str,
             game_port: int | None = None, *, shared_engine_parallel: bool = False, world=None) -> dict:
    del game_port  # Endpoint overrides travel on the CLI via engine_flags().
    env = run_nightly.base_env()
    env.update(run_nightly.private_dirs(home, tmp))
    env.update({
        "TERM": "xterm-256color",
        "LANG": "C.UTF-8",
        "BOT_LIVE_NAME_PREFIX": prefix,
        "LIVE_EVIDENCE_DIR": str(evidence),
        "RS2B0T": str(run_nightly.CATALOG),
        "ENGINE_DIR": str(run_nightly.ENGINE_RUN / "engine"),
        "BOT_NAV_SNAPSHOT_ROOT": str(run_nightly.NAV_SNAPSHOT),
    })
    env.pop("QUESTER_TICK_MS", None)
    if world is not None:
        env.update(ENGINE_DIR=str(world.engine_dir), BOT_LOCKSTEP_SOCK=world.sock)
    elif run_nightly.JOB_DEFAULTS["tick_ms"] is not None and not shared_engine_parallel:
        env["QUESTER_TICK_MS"] = str(run_nightly.JOB_DEFAULTS["tick_ms"])
    quest_id = run_nightly.quester_path_id(cell)
    if quest_id is not None:
        env["QUESTER_PATH"] = quest_id
        env["QUESTER_SUSTAIN_RUN"] = "1"
        env["QUESTER_PATH_DEADLINE_S"] = "2700"
        env["QUESTER_SEED_MODE"] = "exec"
        env["QUESTER_ALLOW_UNQUALIFIED"] = "1"
    if run_nightly.ISOHOME:
        env["ISOHOME_DIR"] = str(home)
        if run_nightly.os.environ.get("ISOHOME_ROOT"):
            env["ISOHOME_ROOT"] = run_nightly.os.environ["ISOHOME_ROOT"]
    if not run_nightly.GPU_CELLS.search(cell):
        env["BOT_CPU"] = "1"
    return env


def engine_flags(game_port: int | None = None, http_port: int | None = None,
                 host: str | None = None) -> list[str]:
    if http_port is not None or host is not None:
        # Dedicated engine slot: both game and HTTP asset endpoints target the slot.
        slot_host = host or run_nightly.ENGINE_HOST
        slot_game = run_nightly.GAME_PORT if game_port is None else game_port
        slot_http = run_nightly.HTTP_PORT if http_port is None else http_port
        return ["--host", slot_host, "--port", str(slot_game), "--asset-host", slot_host,
                "--http-port", str(slot_http)]
    if game_port is not None:
        # The latency proxy listens on loopback on this host. The asset
        # endpoint stays on the real engine, so the HTTP cache path and
        # the OnDemand HTTP fetch stay direct. Pass endpoint flags directly
        # instead of writing legacy servers.json (refused by 0.3.1+ SQLite).
        return ["--host", "127.0.0.1", "--port", str(game_port), "--asset-host", run_nightly.ENGINE_HOST,
                "--http-port", str(run_nightly.HTTP_PORT)]
    if run_nightly.ENGINE_MODE == "remote" or (not run_nightly.IS_WINDOWS and run_nightly.JOB == "quest" and run_nightly.PROFILE == "local-289q"):
        return ["--host", run_nightly.ENGINE_HOST, "--port", str(run_nightly.GAME_PORT), "--asset-host", run_nightly.ENGINE_HOST,
                "--http-port", str(run_nightly.HTTP_PORT)]
    return []


def tui_cmd(binary: Path, cell: str, gate: str | None = None,
            game_port: int | None = None, http_port: int | None = None,
            engine_host: str | None = None, *, world=None) -> list[str]:
    live_name = run_nightly.live_cell_name(cell)
    if world is not None:
        game_port, http_port, engine_host = world.game, world.web, "127.0.0.1"
    cmd = [str(binary), "--profile", run_nightly.launch_profile(),
           *run_nightly.engine_flags(game_port, http_port=http_port, host=engine_host),
           "--engine", str(world.engine_dir if world is not None else run_nightly.ENGINE_RUN / "engine"),
           "--catalog", str(run_nightly.CATALOG), "--live", f"script_{live_name}"]
    return cmd + [gate] if gate else cmd


def panel_cmd(binary: Path, cell: str, game_port: int | None = None,
              http_port: int | None = None, engine_host: str | None = None, world=None) -> list[str]:
    return tui_cmd(binary, cell, game_port=game_port, http_port=http_port, engine_host=engine_host, world=world)


def run_tui(cmd: list[str], env: dict, cwd: Path, stderr_path: Path, cap_s: float
            ) -> tuple[int, bool, str, bool]:
    """Run the tui cell binary on a pseudo-terminal and keep stderr apart.

    Returns the exit code, cap status, cleaned terminal transcript, and quiet-lock status.
    """
    if run_nightly.IS_WINDOWS:
        return run_nightly.run_tui_conpty(cmd, env, cwd, stderr_path, cap_s)
    master, slave = run_nightly.pty.openpty()
    run_nightly.fcntl.ioctl(slave, run_nightly.termios.TIOCSWINSZ, run_nightly.struct.pack("HHHH", 50, 200, 0, 0))
    tty_raw = bytearray()

    def drain() -> None:
        while True:
            try:
                chunk = run_nightly.os.read(master, 65536)
            except OSError:
                return
            if not chunk:
                return
            if len(tty_raw) < 64 << 20:
                tty_raw.extend(chunk)

    started = run_nightly.time.monotonic()
    with stderr_path.open("wb") as stderr:
        proc = run_nightly.popen_group(cmd, env=env, cwd=cwd, stdin=slave, stdout=slave, stderr=stderr)
        run_nightly.os.close(slave)
        reader = run_nightly.threading.Thread(target=drain, daemon=True)
        reader.start()
        run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
        try:
            timed_out, quiet_stopped = _wait_for_cell(proc, started, cap_s)
        finally:
            run_nightly.untrack(proc.pid)
        proc.wait()
        reader.join(timeout=10)
        run_nightly.os.close(master)
    tty_text = run_nightly.ANSI.sub("", tty_raw.decode("utf-8", "replace")).replace("\r", "")
    return proc.returncode, timed_out, tty_text, quiet_stopped


def _wait_for_cell(proc: object, started: float, cap_s: float) -> tuple[bool, bool]:
    """Wait for the cell process, honouring stop, quiet-lock and the cap; return (timed_out, quiet_stopped)."""
    timed_out = False
    quiet_stopped = False
    while True:
        status = _wait_iteration(proc, started, cap_s)
        if status == "quiet":
            quiet_stopped = True
        elif status == "timeout":
            timed_out = True
        if status != "continue":
            break
    return timed_out, quiet_stopped


def _wait_iteration(proc: object, started: float, cap_s: float) -> str:
    """One wait pass; return 'done', 'stopped', 'quiet', 'timeout' or 'continue'."""
    try:
        proc.wait(timeout=0.25)
    except run_nightly.subprocess.TimeoutExpired:
        return _handle_cell_timeout(proc, started, cap_s)
    if run_nightly.note_quiet_lock():
        run_nightly.stop_cell_process(proc.pid, proc)
        return "quiet"
    return "done"


def _handle_cell_timeout(proc: object, started: float, cap_s: float) -> str:
    """React to one wait timeout: kill the tree on a stop signal or cap breach, note a quiet lock;
    return 'continue', 'quiet', 'timeout' or 'stopped'."""
    if run_nightly._stop.is_set():
        run_nightly.kill_tree(proc.pid, proc)
        return "stopped"
    if run_nightly.note_quiet_lock():
        run_nightly.stop_cell_process(proc.pid, proc)
        return "quiet"
    if run_nightly.time.monotonic() - started > cap_s:
        run_nightly.kill_tree(proc.pid, proc)
        return "timeout"
    return "continue"


def run_tui_conpty(cmd: list[str], env: dict, cwd: Path, stderr_path: Path, cap_s: float
                   ) -> tuple[int, bool, str, bool]:
    """Run the Windows TUI on ConPTY and keep stderr in its own file."""
    from winpty import PTY, Backend

    comspec = run_nightly.os.environ.get("COMSPEC", r"C:\Windows\System32\cmd.exe")
    line = run_nightly.subprocess.list2cmdline(cmd) + f' 2>"{stderr_path}"'
    console = PTY(200, 50, backend=Backend.ConPTY)
    block = "\0".join(f"{key}={value}" for key, value in env.items()) + "\0"
    if not console.spawn(comspec, cmdline=f' /d /s /c "{line}"', cwd=str(cwd), env=block):
        raise OSError(f"ConPTY spawn failed: {line}")
    pid = console.pid
    run_nightly.track(pid, lambda: run_nightly.kill_tree(pid))
    chunks: list[str] = []
    started = run_nightly.time.monotonic()
    try:
        timed_out, quiet_stopped = _pump_conpty(console, pid, started, cap_s, chunks)
    finally:
        run_nightly.untrack(pid)
    code = console.get_exitstatus()
    tty_text = run_nightly.ANSI.sub("", "".join(chunks)).replace("\r", "")
    return (code if code is not None else -1), timed_out, tty_text, quiet_stopped


def _pump_conpty(console: object, pid: int, started: float, cap_s: float, chunks: list) -> tuple[bool, bool]:
    """Pump ConPTY output until the process ends or a stop/quiet/cap fires; return (timed_out, quiet_stopped)."""
    size = 0
    timed_out = False
    quiet_stopped = False
    while True:
        chunk = console.read(blocking=False)
        if chunk:
            if size < 64 << 20:
                chunks.append(chunk)
                size += len(chunk)
            continue
        if not console.isalive():
            run_nightly.time.sleep(0.5)
            tail = console.read(blocking=False)
            if tail:
                chunks.append(tail)
                continue
            break
        if run_nightly._stop.is_set():
            run_nightly.kill_tree(pid)
            break
        if run_nightly.note_quiet_lock():
            quiet_stopped = True
            run_nightly.stop_cell_process(pid)
            break
        if run_nightly.time.monotonic() - started > cap_s:
            timed_out = True
            run_nightly.kill_tree(pid)
            break
        run_nightly.time.sleep(0.05)
    return timed_out, quiet_stopped


def run_panel(cmd: list[str], env: dict, cwd: Path, stdout_path: Path, stderr_path: Path,
              cap_s: float) -> tuple[int, bool, bool]:
    """Run the panel cell binary and return the exit code, cap status, and quiet-lock status."""
    started = run_nightly.time.monotonic()
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        proc = run_nightly.popen_group(cmd, env=env, cwd=cwd, stdin=run_nightly.subprocess.DEVNULL, stdout=stdout, stderr=stderr)
        run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
        try:
            timed_out, quiet_stopped = _wait_for_cell(proc, started, cap_s)
        finally:
            run_nightly.untrack(proc.pid)
        proc.wait()
    return proc.returncode, timed_out, quiet_stopped
