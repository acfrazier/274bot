"""Scratch cell capture: copy, instrument, patch, pack, launch and stop one owned engine."""
from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import shutil
import subprocess
import time

from grinch_live_lib.core import (account_store_prelogin, attested_pack_hashes, check_disk,
                                  content_identity, copy_inputs, cargo_case, command_stop_receipts,
                                  decode_respawn_rates, digest_file, digest_inputs, dump,
                                  fixture_rows, patch_content, record_content_patch_evidence,
                                  require_unchanged_attested_packs, reserve_ports, run_owned,
                                  source_identity, stop_tree, wait_ready)
from grinch_live_lib.instrument import (instrument_cycles, instrument_obj_lifecycle,
                                        instrument_take_receipts)


@dataclass
class _Scratch:
    slug: str
    test: str
    timeout: int
    directory: Path
    engine: Path
    content: Path
    launcher: Path
    source_content_identity: str
    copied_content_identity: str
    config: dict
    ports: list
    reservations: list
    env: dict
    lifecycle: Path
    manifest: Path
    authority: dict = field(default_factory=dict)
    process: object = field(default=None)


def _resolve_launcher(args: argparse.Namespace, engine: Path) -> Path:
    # copytree dereferences .bin symlinks; launch the package's original path
    # so TSX's relative module imports still resolve inside the isolated copy.
    tsx = args.engine_dir / "node_modules/.bin/tsx"
    return engine / tsx.resolve().relative_to(args.engine_dir.resolve())


def _instrument(engine: Path, directory: Path, canonical: Path) -> None:
    instrument_obj_lifecycle(engine, directory, canonical)
    instrument_cycles(engine, directory)
    instrument_take_receipts(engine, directory)


def _build_scratch_env(base_env: dict[str, str], engine: Path, ports: list, directory: Path,
                       manifest: Path) -> dict[str, str]:
    return base_env | {"ENGINE_DIR": str(engine), "WORLD_ENGINE_DIR": str(engine),
                       "GRINCH_ENGINE_DIR": str(engine), "GRINCH_GAME_PORT": str(ports[0]),
                       "GRINCH_HTTP_PORT": str(ports[1]), "GRINCH_MANAGEMENT_PORT": str(ports[2]),
                       "GRINCH_ENDPOINT_ID": str(ports[0]), "GRINCH_MEMBERS": "1",
                       "GRINCH_ENGINE_EVIDENCE": str(manifest),
                       "GRINCH_SERVER_LOG": str(directory / "server.log"),
                       "GRINCH_HOST_LOG": str(directory / "host.log")}


def _prepare(args: argparse.Namespace, case: tuple[str, str, int], base_env: dict[str, str],
             original_identity: str, source_content: Path) -> _Scratch:
    slug, test, timeout = case
    directory = args.evidence_dir / "scratch" / slug
    directory.mkdir(parents=True, exist_ok=False)
    check_disk(directory, "copy")
    engine, content = copy_inputs(args.engine_dir, directory, source_content)
    launcher = _resolve_launcher(args, engine)
    source_content_identity = content_identity(source_content)
    copied_content_identity = content_identity(content)
    if copied_content_identity != source_content_identity:
        raise RuntimeError("scratch content differs from its source before patching")
    _instrument(engine, directory, args.evidence_dir)
    config_path = engine / "data/config/world.json"
    config = json.loads(config_path.read_text())
    ports, reservations = reserve_ports()
    config["node"].update(id=ports[0], port=ports[0], members=True, debugProfile=True)
    config["web"].update(port=ports[1], managementPort=ports[2])
    config["build"].update(srcDir="../content", startup=False, liveReload=False)
    config["easyStartup"] = False
    config["login"]["enabled"] = False
    config["friend"]["enabled"] = False
    config["logger"]["enabled"] = False
    dump(config_path, config)
    manifest = directory / "engine-evidence.json"
    env = _build_scratch_env(base_env, engine, ports, directory, manifest)
    s = _Scratch(slug, test, timeout, directory, engine, content, launcher,
                 source_content_identity, copied_content_identity, config, ports,
                 reservations, env, directory / "lifecycle.json", manifest)
    s.authority = _authority_from_scratch(args, s, original_identity)
    return s


def _authority_from_scratch(args: argparse.Namespace, s: _Scratch, original_identity: str) -> dict:
    engine = s.engine
    authority = {"request_id": args.request_id + "/" + s.slug, "scratch_id": str(s.directory),
                 "source_engine_identity": original_identity,
                 "source_content_identity": s.source_content_identity,
                 "engine_identity": source_identity(engine),
                 "content_identity": s.copied_content_identity,
                 "world_identity": digest_file(engine / "data/config/world.json"),
                 "account_store_identity": digest_inputs(engine, [engine / "db.sqlite"] +
                     [path for path in (engine / "data/players").rglob("*") if path.is_file()]),
                 "ports": {name: {"host": "127.0.0.1", "port": port}
                           for name, port in zip(("game", "web", "management"), s.ports)},
                 "members_mode": True, "copied_engine_content_map_inputs_and_account_storage": True,
                 "respawn_phase_convention": "first_object_turn_in_removal_cycle_and_output_after_lifecycle",
                 "content_patch": None, "server_tick_ms": 600, "start_count": 0, "stop_count": 0,
                 "process_tree_stopped": False, "engine_a_touched": False, "engine_q_touched": False}
    authority["ports"].update(probed_free_before_start=True, selected_before_login=True)
    return authority


def _pack_scratch(s: _Scratch) -> None:
    command = [str(s.launcher), "tools/pack/Build.ts"]
    before_hashes: dict[str, str] = {}
    changes: list[dict] = []
    if s.slug.startswith("b-"):
        run_owned(command, cwd=s.engine, env=s.env, log=s.directory / "baseline-pack.log", timeout=900)
        before_hashes = attested_pack_hashes(s.engine)
        patch, changes = patch_content(s.content, fixture_rows(s.slug))
        patch["attested_pack_hashes_before"] = before_hashes
        s.authority["content_patch"] = patch
        s.authority["content_identity"] = content_identity(s.content)
        record_content_patch_evidence(s.directory, changes, patch)
    run_owned(command, cwd=s.engine, env=s.env, log=s.directory / "pack.log", timeout=900)
    if s.slug.startswith("b-"):
        patch = s.authority["content_patch"]
        after_hashes = attested_pack_hashes(s.engine)
        patch.update(real_map_packer_used=True, real_config_packer_used=True,
                     attested_pack_hashes_after=after_hashes)
        record_content_patch_evidence(s.directory, changes, patch)
        patch["raw_respawn_rates"] = decode_respawn_rates(
            s.launcher, s.engine, s.env, s.directory / "respawn-decode.log")
        record_content_patch_evidence(s.directory, changes, patch)
        require_unchanged_attested_packs(before_hashes, after_hashes)
    elif content_identity(s.content) != s.source_content_identity:
        raise RuntimeError("unpatched scratch content changed during pack")
    s.authority["content_identity"] = content_identity(s.content)
    s.authority["account_store_prelogin"] = account_store_prelogin(s.engine, s.config)
    check_disk(s.directory, "start")
    for endpoint in s.reservations:
        endpoint.close()
    s.reservations.clear()


def _launch_scratch(args: argparse.Namespace, s: _Scratch) -> None:
    with (s.directory / "server.log").open("wb") as output:
        s.process = subprocess.Popen([str(s.launcher), "src/app.ts"],
                                     cwd=s.engine, env=s.env, stdin=subprocess.DEVNULL,
                                     stdout=output, stderr=subprocess.STDOUT, start_new_session=True)
        s.authority["start_count"] = 1
        dump(s.manifest, {"scratch": s.authority})
        dump(s.lifecycle, {"pid": s.process.pid, "process_group": s.process.pid, "start_count": 1,
                           "stop_count": 0, "process_tree_stopped": False})
        observed = wait_ready(s.process, s.config, time.monotonic() + 120)
        dump(s.directory / "observed-config.json", observed)
        cargo_case(args, s.test, s.timeout, s.env, s.directory / "capture.log")


def capture_scratch(args: argparse.Namespace, case: tuple[str, str, int], base_env: dict[str, str],
                    original_identity: str, source_content: Path) -> None:
    s = _prepare(args, case, base_env, original_identity, source_content)
    try:
        _pack_scratch(s)
        _launch_scratch(args, s)
    finally:
        for endpoint in s.reservations:
            endpoint.close()
        if s.process is not None:
            stopped = stop_tree(s.process)
            s.authority["stop_count"] = 1
            s.authority["process_tree_stopped"] = stopped["process_tree_stopped"]
            dump(s.lifecycle, stopped | {"start_count": 1, "stop_count": 1})
        dump(s.manifest, {"scratch": s.authority})


def run_scratch(args: argparse.Namespace, case: tuple[str, str, int], base_env: dict[str, str],
                original_identity: str, source_content: Path) -> None:
    directory = args.evidence_dir / "scratch" / case[0]
    try:
        capture_scratch(args, case, base_env, original_identity, source_content)
    finally:
        _cleanup_scratch_copy(directory)


def _scratch_stop_state(directory: Path) -> tuple[bool, bool, list]:
    manifest = directory / "engine-evidence.json"
    authority = json.loads(manifest.read_text())["scratch"] if manifest.is_file() else {}
    engine_stopped = (authority.get("start_count") == 0
                      or authority.get("process_tree_stopped") is True
                      or (not manifest.is_file() and not (directory / "server.log").is_file()))
    commands = command_stop_receipts(directory)
    stopped = engine_stopped and all(command["process_tree_stopped"] for command in commands)
    return stopped, engine_stopped, commands


def _cleanup_scratch_copy(directory: Path) -> None:
    stopped, engine_stopped, commands = _scratch_stop_state(directory)
    if stopped:
        for name in ("engine", "content"):
            copied = directory / name
            if copied.is_dir():
                shutil.rmtree(copied)
    if directory.is_dir():
        dump(directory / "copy-cleanup.json", {
            "process_tree_stopped_or_not_started": stopped,
            "engine_process_tree_stopped_or_not_started": engine_stopped,
            "owned_command_stop_receipts": commands,
            "engine_copy_removed": not (directory / "engine").exists(),
            "content_copy_removed": not (directory / "content").exists(),
        })
    if not stopped:
        raise RuntimeError("scratch process stop is unproven; retaining engine/content copies")