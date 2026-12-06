"""Non-live self-checks for the Grinch runner's patch, port and owned-process logic."""
from __future__ import annotations

import contextlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from grinch_live_lib.core import (ATTESTED_PACK_PATHS, PROTECTED_PORTS, account_store_prelogin,
                                  add_objects, command_stop_receipts, digest_file, fixture_rows,
                                  process_group_alive, require_one_passed_test,
                                  require_unchanged_attested_packs, reserve_ports, run_owned,
                                  username_sha256)
from grinch_live_lib.instrument import (instrument_cycles, instrument_obj_lifecycle,
                                        instrument_take_receipts)


def _check_map_patch() -> None:
    map_input = "==== MAP ====\n0 0 0: 1\n\n==== OBJ ====\n0 1 2: 995 4\n"
    rows = fixture_rows("b-pumpkin-respawns")
    changed = add_objects(map_input, rows)
    assert changed.startswith(map_input) and len(rows) == 3
    assert "0 1 2: 995 4" in changed
    assert "0 49 48: 1959 1" in changed and "0 62 48: 1959 1" in changed


def _check_attested_packs() -> None:
    pack_hashes = {path: "a" * 64 for path in ATTESTED_PACK_PATHS}
    require_unchanged_attested_packs(pack_hashes, pack_hashes.copy())
    try:
        require_unchanged_attested_packs(
            pack_hashes, pack_hashes | {"server/obj.dat": "b" * 64})
    except RuntimeError:
        pass
    else:
        raise AssertionError("a changed attested pack was accepted")


def _check_ports() -> None:
    ports, reservations = reserve_ports()
    try:
        assert len(set(ports)) == 3 and not set(ports) & PROTECTED_PORTS
    finally:
        for endpoint in reservations:
            endpoint.close()


def _check_test_cardinality() -> None:
    require_one_passed_test("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;")
    for invalid in ("test result: ok. 0 passed; 0 failed; 0 ignored;",
                    "test result: ok. 1 passed; 0 failed; 1 ignored;",
                    "test result: FAILED. 0 passed; 1 failed; 0 ignored;"):
        try:
            require_one_passed_test(invalid)
        except RuntimeError:
            pass
        else:
            raise AssertionError("an empty, ignored or failed live-test result was accepted")


def _check_account_store(directory: Path) -> None:
    account_store_fixture = directory / "account-store"
    save_directory = account_store_fixture / "data/players/main"
    save_directory.mkdir(parents=True)
    with contextlib.closing(sqlite3.connect(account_store_fixture / "db.sqlite")) as database:
        database.execute("CREATE TABLE account (username TEXT NOT NULL)")
        database.execute("INSERT INTO account(username) VALUES (?)", ("DbExisting",))
        database.commit()
    (save_directory / "SaveExisting.sav").write_bytes(b"binary-save-fixture")
    snapshot = account_store_prelogin(
        account_store_fixture,
        {"node": {"profile": "main"}},
    )
    assert snapshot["database_username_sha256"] == [username_sha256("DbExisting")]
    assert snapshot["profile_save_name_sha256"] == [username_sha256("SaveExisting")]
    assert snapshot["save_representation"].startswith("R289 binary Player.save()")
    assert "DbExisting" not in json.dumps(snapshot)
    assert "SaveExisting" not in json.dumps(snapshot)


def _run_owned_case(directory: Path, name: str, source: str, timeout: int, expected_error) -> None:
    log = directory / f"{name}.log"
    try:
        run_owned([sys.executable, "-c", source], cwd=directory,
                  env=os.environ.copy(), log=log, timeout=timeout)
    except (RuntimeError, subprocess.TimeoutExpired) as error:
        if expected_error is None or not isinstance(error, expected_error):
            raise
    else:
        assert expected_error is None, f"{name} did not fail as required"
    receipt = json.loads(log.with_suffix(".process.json").read_text())
    assert receipt["process_tree_stopped"] is True
    assert receipt["pid"] == receipt["process_group"]
    assert not process_group_alive(receipt["process_group"])


def _check_owned_processes(directory: Path) -> None:
    for name, source, timeout, expected_error in [
            ("success", "print('owned process success')", 5, None),
            ("failure", "raise SystemExit(7)", 5, RuntimeError),
            ("timeout", "import time; time.sleep(2)", 1, subprocess.TimeoutExpired)]:
        _run_owned_case(directory, name, source, timeout, expected_error)


def _check_command_stop_receipts(directory: Path) -> None:
    # Missing command-stop receipts must retain copies even before server start.
    stop_fixture = directory / "command-stop-fixture"
    stop_fixture.mkdir()
    (stop_fixture / "pack.log").write_text("synthetic missing-receipt input\n")
    assert not all(entry["process_tree_stopped"] for entry in command_stop_receipts(stop_fixture))
    shutil.copyfile(directory / "success.process.json", stop_fixture / "pack.process.json")
    assert all(entry["process_tree_stopped"] for entry in command_stop_receipts(stop_fixture))
    (stop_fixture / "capture.log").write_text("synthetic missing-receipt input\n")
    assert not all(entry["process_tree_stopped"] for entry in command_stop_receipts(stop_fixture))


def _check_instrumentation(directory: Path, engine: Path) -> None:
    if not engine.is_absolute():
        raise ValueError("--engine-dir must be absolute for source compatibility checks")
    copied = directory / "engine"
    paths = ("src/engine/World.ts", "src/engine/entity/Obj.ts",
             "src/network/game/client/handler/OpObjHandler.ts")
    source_digests = {}
    for relative in paths:
        source = engine / relative
        source_digests[relative] = digest_file(source)
        destination = copied / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, destination)
    instrument_obj_lifecycle(copied, directory)
    instrument_cycles(copied, directory)
    instrument_take_receipts(copied, directory)
    for relative in paths:
        assert digest_file(engine / relative) == source_digests[relative]
        destination = copied / relative
        assert digest_file(destination) != source_digests[relative]
        subprocess.run([str(engine / "node_modules/.bin/esbuild"), str(destination),
                        "--format=esm", "--log-level=error",
                        f"--outfile={directory / (destination.stem + '.mjs')}"],
                       check=True, stdin=subprocess.DEVNULL)
    for instrument in (instrument_obj_lifecycle, instrument_cycles, instrument_take_receipts):
        try:
            instrument(copied, directory)
        except ValueError:
            pass
        else:
            raise AssertionError("duplicate source instrumentation was accepted")


def self_test(engine: Path | None = None) -> None:
    # Local input/process checks are not live evidence or an engine qualification.
    _check_map_patch()
    _check_attested_packs()
    _check_ports()
    _check_test_cardinality()
    with tempfile.TemporaryDirectory(prefix="grinch-runner-self-test-") as temporary:
        directory = Path(temporary)
        _check_account_store(directory)
        _check_owned_processes(directory)
        _check_command_stop_receipts(directory)
        if engine is not None:
            _check_instrumentation(directory, engine)
    print("PASS: Grinch runner patch, port, exact-test-cardinality and owned-process checks (non-live)")