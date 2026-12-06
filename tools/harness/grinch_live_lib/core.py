"""Shared constants and process/identity/fixture helpers for the Grinch runner."""
from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request

PROTECTED_PORTS = {44594, 1080, 9898, 44694, 1180, 9988}
ANCHOR = (3185, 3440, 0)
NEAR = (3184, 3440, 0)
OUTSIDE = (3198, 3440, 0)
CASES = {
    "A": [("a-tradeable-drops", "grinch_a_tradeable_drops_live", 360),
          ("a-green-mask-selection", "grinch_a_green_mask_selection_live", 360),
          ("a-negative-candidates", "grinch_a_negative_candidates_live", 360),
          ("a-private-untradeable-drops", "grinch_a_private_untradeable_drops_live", 300)],
    "B": [("b-pumpkin-respawns", "grinch_b_pumpkin_respawns_live", 850),
          ("b-contested-pumpkin", "grinch_b_contested_pumpkin_live", 1500),
          ("b-scythe-duplicate", "grinch_b_scythe_duplicate_live", 520),
          ("b-bunny-ears-duplicate", "grinch_b_bunny_ears_duplicate_live", 520),
          ("b-yoyo-repeat", "grinch_b_yoyo_repeat_live", 500)],
    "C": [("c-deposit-28", "grinch_c_deposit_28_live", 650),
          ("c-deposit-27-preserve-item", "grinch_c_deposit_27_preserve_item_live", 650),
          ("c-inventory-blocked", "grinch_c_inventory_blocked_live", 180)],
}
OBJECTS = {
    1959: "scripts/skill_cooking/configs/cooking_generic/cooking.obj",
    1419: "scripts/_unpack/225/all.obj",
    1037: "scripts/general_use/configs/holiday.obj",
    4079: "scripts/holidayevents/xmas2004/configs/xmas_yoyo.obj",
}
ATTESTED_PACK_PATHS = ("server/obj.dat", "server/npc.dat", "client/config")


def dump(path: Path, value: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, sort_keys=True, indent=2) + "\n", encoding="utf-8")


def digest_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(65536):
            digest.update(chunk)
    return digest.hexdigest()


def digest_inputs(root: Path, paths: list[Path]) -> str:
    digest = hashlib.sha256()
    for path in sorted(paths):
        digest.update(path.relative_to(root).as_posix().encode())
        digest.update(b"\0")
        digest.update(bytes.fromhex(digest_file(path)))
    return digest.hexdigest()


def require_unchanged_attested_packs(before: dict[str, str], after: dict[str, str]) -> None:
    expected = set(ATTESTED_PACK_PATHS)
    for label, hashes in (("before", before), ("after", after)):
        if set(hashes) != expected:
            raise RuntimeError(f"{label} attested-pack hashes do not cover exactly {sorted(expected)}")
        if any(not isinstance(value, str) or re.fullmatch(r"[0-9a-f]{64}", value) is None
               for value in hashes.values()):
            raise RuntimeError(f"{label} attested-pack hashes contain an invalid SHA-256")
    changed = [path for path in ATTESTED_PACK_PATHS if before[path] != after[path]]
    if changed:
        details = ", ".join(f"{path}: {before[path]} -> {after[path]}" for path in changed)
        raise RuntimeError(f"map-only B patch changed attested pack hashes: {details}")


def attested_pack_hashes(engine: Path) -> dict[str, str]:
    pack = engine / "data/pack"
    return {relative: digest_file(pack / relative) for relative in ATTESTED_PACK_PATHS}


def source_identity(engine: Path) -> str:
    paths = [engine / "package.json", engine / "package-lock.json"]
    for directory in (engine / "src", engine / "tools"):
        paths.extend(path for path in directory.rglob("*") if path.is_file())
    return digest_inputs(engine, paths)


def content_identity(content: Path) -> str:
    return digest_inputs(content, [path for directory in (content / "scripts", content / "maps")
                                   for path in directory.rglob("*") if path.is_file()])


def add_objects(text: str, rows: list[dict]) -> str:
    marker = "==== OBJ ===="
    if text.count(marker) != 1:
        raise ValueError("JM2 fixture map must contain exactly one OBJ section")
    start = text.index(marker) + len(marker)
    end = text.find("====", start)
    if end < 0:
        end = len(text)
    additions = []
    for row in rows:
        tile = row["tile"]
        additions.append(f'{tile["plane"]} {tile["x"] % 64} {tile["z"] % 64}: '
                         f'{row["item_id"]} {row["quantity"]}')
    patched = text[:end].rstrip("\n") + "\n" + "\n".join(additions) + "\n" + text[end:]
    if patched[:start] != text[:start]:
        raise ValueError("object patch changed a non-object map section")
    return patched


def spawn(item: int, position: tuple[int, int, int]) -> dict:
    x, z, plane = position
    return {"item_id": item, "quantity": 1, "tile": {"x": x, "z": z, "plane": plane}}


def fixture_rows(slug: str) -> list[dict]:
    if slug == "b-pumpkin-respawns":
        return [spawn(1959, position) for position in (ANCHOR, NEAR, OUTSIDE)]
    item = {"b-contested-pumpkin": 1959, "b-scythe-duplicate": 1419,
            "b-bunny-ears-duplicate": 1037, "b-yoyo-repeat": 4079}[slug]
    return [spawn(item, ANCHOR)]


def _reserve_port(preferred: int, sockets: list) -> socket.socket:
    endpoint = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sockets.append(endpoint)
    try:
        endpoint.bind(("127.0.0.1", preferred))
    except OSError:
        endpoint.bind(("127.0.0.1", 0))
    return endpoint


def reserve_ports() -> tuple[list[int], list[socket.socket]]:
    sockets: list[socket.socket] = []
    ports: list[int] = []
    try:
        for preferred in (44794, 1280, 10098):
            endpoint = _reserve_port(preferred, sockets)
            port = endpoint.getsockname()[1]
            if port in PROTECTED_PORTS or port in ports:
                raise RuntimeError("port allocator selected a protected or duplicate endpoint")
            endpoint.listen(1)
            ports.append(port)
        return ports, sockets
    except BaseException:
        for endpoint in sockets:
            endpoint.close()
        raise


def process_group_alive(pid: int) -> bool:
    try:
        os.killpg(pid, 0)
        return True
    except ProcessLookupError:
        return False


def stop_tree(process: subprocess.Popen) -> dict:
    # Match tools/nightly/run_nightly.py: only the group this runner created.
    if process_group_alive(process.pid):
        os.killpg(process.pid, signal.SIGTERM)
    try:
        process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        pass
    if process_group_alive(process.pid):
        os.killpg(process.pid, signal.SIGKILL)
    process.wait(timeout=15)
    deadline = time.monotonic() + 15
    while process_group_alive(process.pid) and time.monotonic() < deadline:
        time.sleep(0.05)
    stopped = not process_group_alive(process.pid)
    if not stopped:
        raise RuntimeError(f"owned process group {process.pid} survived termination")
    return {"pid": process.pid, "process_group": process.pid,
            "return_code": process.returncode, "process_tree_stopped": stopped}


def run_owned(command: list[str], *, cwd: Path, env: dict[str, str], log: Path,
              timeout: int) -> None:
    receipt = log.with_suffix(".process.json")
    with log.open("wb") as output:
        process = subprocess.Popen(command, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=subprocess.STDOUT, start_new_session=True)
        identity = {"command": command, "cwd": str(cwd), "pid": process.pid,
                    "process_group": process.pid}
        try:
            dump(receipt, identity | {"process_tree_stopped": False})
            code = process.wait(timeout=timeout)
        finally:
            stopped = stop_tree(process) if process_group_alive(process.pid) else {
                "return_code": process.returncode, "process_tree_stopped": True}
            dump(receipt, identity | stopped)
    if code:
        raise RuntimeError(f"command exited {code}: {command}; see {log}")


def username_sha256(username: object) -> str:
    if not isinstance(username, str) or not username or not username.isascii():
        raise RuntimeError("scratch account store contains an unsupported non-ASCII username")
    return hashlib.sha256(username.lower().encode("ascii")).hexdigest()


def account_store_prelogin(engine: Path, config: dict) -> dict:
    node = config.get("node")
    if not isinstance(node, dict):
        raise RuntimeError("scratch world config lacks its node profile")
    profile = node.get("profile", "main")
    if (not isinstance(profile, str) or not profile or profile in (".", "..")
            or "/" in profile or "\\" in profile):
        raise RuntimeError("scratch world config has an invalid node.profile")

    database_path = engine / "db.sqlite"
    try:
        with contextlib.closing(sqlite3.connect(
                f"file:{database_path.as_posix()}?mode=ro", uri=True)) as database:
            database_usernames = sorted({
                username_sha256(row[0])
                for row in database.execute("SELECT username FROM account")
            })
    except sqlite3.Error as error:
        raise RuntimeError(f"read pre-login db.sqlite.account usernames: {error}") from error

    save_directory = engine / "data/players" / profile
    if save_directory.exists() and not save_directory.is_dir():
        raise RuntimeError(f"pre-login player-save path is not a directory: {save_directory}")
    profile_save_names = set()
    if save_directory.is_dir():
        for entry in save_directory.iterdir():
            if entry.name.endswith(".sav"):
                profile_save_names.add(username_sha256(entry.name[:-4]))

    return {
        "captured_before_server_start": True,
        "database_path": "db.sqlite",
        "account_table": "account",
        "database_username_sha256": database_usernames,
        "profile": profile,
        "save_directory": f"data/players/{profile}",
        "save_directory_exists": save_directory.is_dir(),
        "save_suffix": ".sav",
        "username_hash_scheme": "sha256-utf8-ascii-lowercase",
        "profile_save_name_sha256": sorted(profile_save_names),
        "save_representation": "R289 binary Player.save() (magic 0x2004, version 7, CRC32)",
    }


def copy_inputs(source: Path, destination: Path, source_content: Path) -> tuple[Path, Path]:
    engine = destination / "engine"
    content = destination / "content"
    # No hardlinks or writable symlinks back into Engine A, including node_modules.
    shutil.copytree(source, engine, symlinks=False,
                    ignore=shutil.ignore_patterns(".git", ".husky", "*.log", "db.sqlite-wal", "db.sqlite-shm"))
    shutil.copytree(source_content, content, symlinks=False,
                    ignore=shutil.ignore_patterns(".git", ".husky"))
    # SQLite's online backup gives one consistent account snapshot, including WAL.
    (engine / "db.sqlite").unlink()
    with contextlib.closing(sqlite3.connect(f"file:{source / 'db.sqlite'}?mode=ro", uri=True)) as original:
        with contextlib.closing(sqlite3.connect(engine / "db.sqlite")) as copied:
            original.backup(copied)
    if not (engine / "data/players").is_dir() or not (content / "maps").is_dir():
        raise RuntimeError("copy lacks player storage or real map inputs")
    return engine, content


def patch_content(content: Path, rows: list[dict]) -> tuple[dict, list[dict]]:
    changes = []
    object_hashes_before = {
        item_id: digest_file(content / relative) for item_id, relative in OBJECTS.items()
    }
    unknown_items = sorted({row["item_id"] for row in rows} - OBJECTS.keys())
    if not rows or unknown_items:
        raise ValueError(f"B map patch has no rows or unknown object IDs: {unknown_items}")
    by_map: dict[str, list[dict]] = {}
    for row in rows:
        tile = row["tile"]
        relative = f'maps/m{tile["x"] // 64}_{tile["z"] // 64}.jm2'
        by_map.setdefault(relative, []).append(row)
    for relative, additions in by_map.items():
        path = content / relative
        before = path.read_text(encoding="utf-8")
        after = add_objects(before, additions)
        path.write_text(after, encoding="utf-8")
        changes.append({"path": relative, "before_sha256": hashlib.sha256(before.encode()).hexdigest(),
                        "after_sha256": digest_file(path), "added_obj_rows": additions})
    object_hashes_after = {
        item_id: digest_file(content / relative) for item_id, relative in OBJECTS.items()
    }
    if object_hashes_after != object_hashes_before:
        raise RuntimeError("map-only B patch changed a named OBJ config source")
    raw = json.dumps(changes, sort_keys=True, separators=(",", ":")).encode()
    return ({
        "sha256": hashlib.sha256(raw).hexdigest(), "preserved_existing_map_rows": True,
        "real_map_packer_used": False, "real_config_packer_used": False,
        "attested_pack_hashes_before": {}, "attested_pack_hashes_after": {},
        "raw_respawn_rates": {}, "static_spawns": rows,
    }, changes)


def record_content_patch_evidence(evidence: Path, changes: list[dict], patch: dict) -> None:
    dump(evidence / "content-patch.json", {
        "changes": changes,
        "sha256": patch["sha256"],
        "attested_pack_hashes_before": patch["attested_pack_hashes_before"],
        "attested_pack_hashes_after": patch["attested_pack_hashes_after"],
        "raw_respawn_rates": patch["raw_respawn_rates"],
        "static_spawns": patch["static_spawns"],
        "real_map_packer_used": patch["real_map_packer_used"],
        "real_config_packer_used": patch["real_config_packer_used"],
    })


def decode_respawn_rates(launcher: Path, engine: Path, env: dict[str, str],
                         log: Path) -> dict[int, int]:
    item_ids = sorted(OBJECTS)
    decoder = (
        "import ObjType from '#/cache/config/ObjType.js'; "
        "ObjType.load('data/pack'); "
        "const ids = JSON.parse(process.env.GRINCH_RESPAWN_ITEM_IDS); "
        "console.log('GRINCH_RESPAWN_RATES=' + JSON.stringify("
        "Object.fromEntries(ids.map((id) => [id, ObjType.get(id).respawnrate]))));"
    )
    run_owned([str(launcher), "--input-type=module", "--eval", decoder], cwd=engine,
              env=env | {"GRINCH_RESPAWN_ITEM_IDS": json.dumps(item_ids)},
              log=log, timeout=120)
    output = log.read_text(encoding="utf-8", errors="replace").splitlines()
    records = [line.removeprefix("GRINCH_RESPAWN_RATES=") for line in output
               if line.startswith("GRINCH_RESPAWN_RATES=")]
    if len(records) != 1:
        raise RuntimeError("real ObjType decoder did not emit exactly one respawn-rate record")
    decoded = json.loads(records[0])
    expected = {str(item_id) for item_id in item_ids}
    if not isinstance(decoded, dict) or set(decoded) != expected or any(
            type(rate) is not int for rate in decoded.values()):
        raise RuntimeError("real ObjType decoder returned incomplete or invalid respawn rates")
    return {int(item_id): rate for item_id, rate in decoded.items()}


def wait_ready(process: subprocess.Popen, config: dict, deadline: float) -> dict:
    url = f'http://127.0.0.1:{config["web"]["managementPort"]}/setup/config'
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError("scratch engine exited before its endpoint became ready")
        try:
            with urllib.request.urlopen(url, timeout=2) as response:
                observed = json.load(response)["config"]
            # The engine endpoint returns its WorldConfig, not an inferred profile.
            if (observed["node"]["id"] != config["node"]["id"]
                    or observed["node"]["port"] != config["node"]["port"]
                    or observed["web"]["port"] != config["web"]["port"]
                    or observed["web"]["managementPort"] != config["web"]["managementPort"]
                    or observed["node"]["members"] is not True):
                raise RuntimeError("scratch setup/config did not match its chosen endpoints and members mode")
            return observed
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            time.sleep(0.2)
    raise TimeoutError("scratch engine readiness exceeded 120 seconds")


def require_one_passed_test(text: str) -> None:
    if not re.search(r"^test result: ok[.] 1 passed; 0 failed; 0 ignored;", text, re.MULTILINE):
        raise RuntimeError("the exact live test did not execute and pass once")


def cargo_case(args: argparse.Namespace, name: str, timeout: int, env: dict[str, str], log: Path) -> None:
    command = [str(args.isohome), "cargo", "test", "-p", "host-play", "--features",
               "test-support,live-harness", "--test", "grinch_live", name,
               "--", "--ignored", "--exact", "--nocapture", "--test-threads=1"]
    run_owned(command, cwd=args.worktree, env=env | {"GRINCH_STDERR_LOG": str(log)},
              log=log, timeout=timeout)
    require_one_passed_test(log.read_text(encoding="utf-8", errors="replace"))


def check_disk(directory: Path, phase: str) -> None:
    free = shutil.disk_usage(directory).free
    minimum = 130 * 1024 ** 3
    dump(directory / f"disk-{phase}.json", {"free_bytes": free, "minimum_bytes": minimum})
    if free < minimum:
        raise RuntimeError(f"scratch disk below Main's 130 GiB minimum before {phase}")


def command_stop_receipts(directory: Path) -> list[dict]:
    receipts = []
    for name in ("baseline-pack", "pack", "respawn-decode", "capture"):
        if not (directory / f"{name}.log").is_file():
            continue
        path = directory / f"{name}.process.json"
        stopped = path.is_file() and json.loads(path.read_text()).get("process_tree_stopped") is True
        receipts.append({"command": name, "receipt": str(path), "process_tree_stopped": stopped})
    return receipts