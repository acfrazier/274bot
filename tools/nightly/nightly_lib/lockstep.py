"""Per-cell rev-289 worlds. Keep the stage layout in sync with lockstep_gym_server_support/stage.rs."""

from __future__ import annotations

from contextlib import ExitStack, contextmanager
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import threading
import time
from typing import NamedTuple

import run_nightly

_LOOPBACK = "127.0.0.1"
_PAIR_CELLS = frozenset({"nav_door", "nature_crafter_air", "mule_crafter_air", "flax_runner",
                         "script_trade", "duel_arena", "clue_duel_3554", "jive_kq_four"})
_TIMING_PREFIXES = ("relog", "latency", "world_boundary", "rate_limit", "render_", "quest_watch_speed")
_PORT_LOCK = threading.Lock()
_LEASED_PORTS: set[int] = set()


class LockstepError(RuntimeError):
    """A private engine could not serve this cell."""


class LockstepWorld(NamedTuple):
    engine_dir: Path
    game: int
    web: int
    management: int
    control: int

    @property
    def sock(self) -> str:
        return f"tcp://{_LOOPBACK}:{self.control}"


def lockstep_eligible(cell: str) -> bool:
    return (cell not in _PAIR_CELLS and not cell.startswith("pair_")
            and not cell.startswith(_TIMING_PREFIXES) and not cell.endswith("_377"))


def uses_lockstep(cell: str, step: str | None = None) -> bool:
    return run_nightly.LOCKSTEP and step != "latency" and lockstep_eligible(cell)


@contextmanager
def _lease_world(stage: Path):
    # Keep the four binds simultaneous. The registry covers the gap between
    # closing them and Node listening when several worker threads start at once.
    ports = []
    with _PORT_LOCK, ExitStack() as stack:
        while len(ports) < 4:
            listener = stack.enter_context(socket.socket())
            listener.bind((_LOOPBACK, 0))
            port = listener.getsockname()[1]
            if port not in _LEASED_PORTS:
                ports.append(port)
        _LEASED_PORTS.update(ports)
    try:
        yield LockstepWorld(stage, *ports)
    finally:
        with _PORT_LOCK:
            _LEASED_PORTS.difference_update(ports)


def _share_tree(source: Path, dest: Path) -> None:
    """Share only immutable inputs. Windows junctions do not require symlink privileges."""
    if not source.exists():
        return
    if not source.is_dir():
        shutil.copyfile(source, dest)
    elif run_nightly.IS_WINDOWS:
        import _winapi
        _winapi.CreateJunction(str(source), str(dest))
    else:
        dest.symlink_to(source, target_is_directory=True)


def stage_lockstep_world(source: Path, world: LockstepWorld) -> None:
    stage = world.engine_dir
    (stage / "data/players").mkdir(parents=True)
    for name in ("src", "node_modules", "package.json", "tsconfig.json", "tools", "public", "view", "prisma",
                 "data/pack", "data/raw", "data/symbols", "db.sqlite"):
        _share_tree(source / name, stage / name)
    config = stage / "data/config"
    shutil.copytree(source / "data/config", config, copy_function=shutil.copyfile)
    path = config / "world.json"
    doc = run_nightly.json.loads(path.read_text(encoding="utf-8"))
    if doc.get("engine", {}).get("revision", 289) != 289:
        raise LockstepError("lockstep requires a revision-289 engine")
    doc["easyStartup"] = False
    doc["node"].update(host=_LOOPBACK, port=world.game, members=True)
    doc["web"].update(host=_LOOPBACK, port=world.web, managementPort=world.management)
    doc["build"].update(startup=False, liveReload=False)
    doc.setdefault("db", {})["backend"] = "sqlite"
    for service in ("login", "friend", "logger"):
        doc.setdefault(service, {})["enabled"] = False
    path.write_text(run_nightly.json.dumps(doc), encoding="utf-8")


def _await_world(proc, world: LockstepWorld, deadline: float) -> None:
    # Same startup budget as ManagedEngine::await_listen. The control server
    # accepts more than one connection; probing it sends no tick commands.
    deadline = min(deadline, time.monotonic() + 45)
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise LockstepError(f"lockstep engine exited {proc.returncode}; see lockstep-engine.log")
        if run_nightly.note_quiet_lock() or run_nightly._stop.is_set():
            raise LockstepError(run_nightly._quiet_lock_reason or "nightly stopped")
        try:
            for port in (world.control, world.web, world.game):
                socket.create_connection((_LOOPBACK, port), timeout=0.1).close()
        except OSError:
            run_nightly._stop.wait(0.05)
            continue
        ok, detail, _ = run_nightly._check_engine_endpoint(_LOOPBACK, world.game, world.web)
        if not ok:
            raise LockstepError(f"lockstep engine: {detail}")
        return
    raise LockstepError("lockstep engine startup timed out; see lockstep-engine.log")


def lockstep_env(world: LockstepWorld) -> dict:
    env = run_nightly.base_env()
    home, tmp = world.engine_dir / "home", world.engine_dir / "tmp"
    home.mkdir()
    tmp.mkdir()
    env.update(run_nightly.private_dirs(home, tmp), LOCKSTEP_SOCK=world.sock)
    return env


def _launch_world(world: LockstepWorld, output):
    cmd = [run_nightly.os.environ.get("NODE_BIN") or "node", "--import", "tsx", "src/app.ts"]
    return run_nightly.popen_group(cmd, cwd=world.engine_dir, env=lockstep_env(world),
                                   stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)


def _start_world(stack: ExitStack, source: Path, work: Path, cell_dir: Path):
    try:
        work.mkdir(parents=True, exist_ok=True)
        stage = stack.enter_context(tempfile.TemporaryDirectory(prefix="ls-", dir=work))
        world = stack.enter_context(_lease_world(Path(stage)))
        stage_lockstep_world(source, world)
        output = stack.enter_context((cell_dir / "lockstep-engine.log").open("wb"))
        return world, _launch_world(world, output)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        raise LockstepError(f"lockstep engine startup: {error}") from error


def _stop_world(proc) -> None:
    run_nightly.untrack(proc.pid)
    if proc.poll() is None:
        run_nightly.kill_tree(proc.pid, proc)
    proc.wait()


@contextmanager
def lockstep_world(work: Path, cell_dir: Path, deadline: float):
    source = run_nightly.LOCKSTEP_ENGINE
    if source is None:
        raise LockstepError("NIGHTLY_LOCKSTEP=1 requires a patched NIGHTLY_LOCKSTEP_ENGINE or ENGINE_PRISTINE")
    with ExitStack() as stack:
        world, proc = _start_world(stack, source, work, cell_dir)
        run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
        try:
            _await_world(proc, world, deadline)
            yield world
        finally:
            _stop_world(proc)
