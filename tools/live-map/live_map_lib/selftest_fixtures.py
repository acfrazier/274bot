"""Git fixture builders for the live-map self-test's submodule scenarios."""
from __future__ import annotations

import os
from pathlib import Path
import subprocess
import tempfile

from live_map_lib.constants import CLIENT_SUBMODULE_PATH
from live_map_lib.gitdiff import _git_output
from live_map_lib.gitdiff import diff_paths
from live_map_lib.mapfile import load_map
from live_map_lib.model import MapError
from live_map_lib.planning import make_plan


_EXPECTED_LOGIN_CELLS = frozenset(
    {
        "host.cache-cold-fill-live",
        "host.login-key-live",
        "host.public-update-w1-live",
        "host.public-update-w2-live",
        "host.public-update-w3-live",
        "host.scriptless-idle-held",
        "host.transport-dead-server",
        "host.transport-relog",
        "panel.headed-nav-script",
        "panel.headed-render",
    }
)


def git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", *args], cwd=repo, check=True, capture_output=True, text=True
    )


def head_of(repo: Path) -> str:
    return _git_output(repo, "rev-parse", "HEAD").strip()


def check_test_tmpdir(test) -> Path:
    """Validate LIVE_MAP_TEST_TMPDIR against LIVE_EVIDENCE_DIR and mkdir it."""
    raw_evidence = os.environ.get("LIVE_MAP_TEST_TMPDIR")
    raw_root = os.environ.get("LIVE_EVIDENCE_DIR")
    test.assertTrue(raw_root, "set LIVE_EVIDENCE_DIR to the configured evidence root")
    test.assertTrue(
        raw_evidence,
        "set LIVE_MAP_TEST_TMPDIR to a path under LIVE_EVIDENCE_DIR",
    )
    evidence_root = Path(raw_root).resolve()
    evidence = Path(raw_evidence).resolve()
    try:
        evidence.relative_to(evidence_root)
    except ValueError:
        test.fail("LIVE_MAP_TEST_TMPDIR must be under LIVE_EVIDENCE_DIR")
    try:
        evidence.relative_to(Path(tempfile.gettempdir()).resolve())
    except ValueError:
        pass
    else:
        test.fail(
            "LIVE_MAP_TEST_TMPDIR must not be under the system temporary directory"
        )
    evidence.mkdir(parents=True, exist_ok=True)
    return evidence


def init_repo(repo: Path) -> None:
    repo.mkdir(parents=True, exist_ok=True)
    git(repo, "init", "--quiet")
    git(repo, "config", "user.name", "Live Map Test")
    git(repo, "config", "user.email", "live-map-test@example.invalid")


def build_client_baseline(client: Path) -> Path:
    client_file = client / "crates/client/src/client/client.rs"
    client_file.parent.mkdir(parents=True)
    client_file.write_text("pub fn login() { /* before */ }\n", encoding="utf-8")
    git(client, "add", "crates/client/src/client/client.rs")
    git(client, "commit", "--quiet", "-m", "client baseline")
    return client_file


def add_submodule(parent: Path, client: Path) -> str:
    git(
        parent,
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        str(client),
        CLIENT_SUBMODULE_PATH,
    )
    git(parent, "config", "user.name", "Live Map Test")
    git(parent, "config", "user.email", "live-map-test@example.invalid")
    git(parent, "commit", "--quiet", "-m", "baseline")
    return head_of(parent)


def commit_and_sync(
    client: Path,
    parent: Path,
    client_message: str,
    parent_message: str,
    add_args: list[str],
) -> str:
    """Commit staged client changes, then fetch and bump the parent gitlink."""
    git(client, "add", *add_args)
    git(client, "commit", "--quiet", "-m", client_message)
    commit = head_of(client)
    submodule = parent / CLIENT_SUBMODULE_PATH
    git(submodule, "fetch", "origin", commit)
    git(submodule, "checkout", "--detach", commit)
    git(parent, "add", CLIENT_SUBMODULE_PATH)
    git(parent, "commit", "--quiet", "-m", parent_message)
    return head_of(parent)


def rewrite_login(client_file: Path) -> None:
    client_file.write_text("pub fn login() { /* after */ }\n", encoding="utf-8")


def write_client_tests(client: Path) -> None:
    test_file = client / "crates/client/src/client/client_tests.rs"
    test_file.write_text("#[test] fn test_only_bump() {}\n", encoding="utf-8")


def move_client_source(client: Path) -> None:
    moved_old = client / "crates/client/src/client/client.rs"
    moved_new = client / "crates/client/tests/client.rs"
    moved_new.parent.mkdir(parents=True, exist_ok=True)
    moved_old.rename(moved_new)


def commit_missing_gitlink(parent: Path, missing: str) -> str:
    git(
        parent,
        "update-index",
        "--add",
        "--cacheinfo",
        f"160000,{missing},{CLIENT_SUBMODULE_PATH}",
    )
    git(parent, "commit", "--quiet", "-m", "missing old submodule object")
    return head_of(parent)


def restore_gitlink(parent: Path, oid: str) -> str:
    git(
        parent,
        "update-index",
        "--cacheinfo",
        f"160000,{oid},{CLIENT_SUBMODULE_PATH}",
    )
    git(parent, "commit", "--quiet", "-m", "restore real submodule object")
    return head_of(parent)


def assert_login_plan(test, parent: Path, base: str, login_update: str) -> None:
    config = load_map()
    login_plan = make_plan(diff_paths(f"{base}..{login_update}", parent), config)
    test.assertEqual({cell.name for cell in login_plan.cells}, _EXPECTED_LOGIN_CELLS)
    test.assertEqual(login_plan.uncovered, ())
    test.assertEqual(login_plan.unclassified, ())


def assert_test_plan(test, parent: Path, login_update: str, test_update: str) -> None:
    config = load_map()
    test_plan = make_plan(diff_paths(f"{login_update}..{test_update}", parent), config)
    test.assertEqual([cell.name for cell in test_plan.cells], ["panel.headed-render"])
    test.assertEqual(
        test_plan.not_live,
        (f"{CLIENT_SUBMODULE_PATH}/crates/client/src/client/client_tests.rs",),
    )
    test.assertEqual(test_plan.uncovered, ())
    test.assertEqual(test_plan.unclassified, ())


def assert_moved_plan(test, parent: Path, test_update: str, moved_update: str) -> None:
    config = load_map()
    moved_paths = diff_paths(f"{test_update}..{moved_update}", parent)
    old_path = f"{CLIENT_SUBMODULE_PATH}/crates/client/src/client/client.rs"
    new_path = f"{CLIENT_SUBMODULE_PATH}/crates/client/tests/client.rs"
    test.assertIn(old_path, moved_paths)
    test.assertIn(new_path, moved_paths)
    moved_plan = make_plan(moved_paths, config)
    test.assertEqual({cell.name for cell in moved_plan.cells}, _EXPECTED_LOGIN_CELLS)
    test.assertEqual(moved_plan.uncovered, ())
    test.assertEqual(moved_plan.unclassified, ())
    test.assertEqual(moved_plan.not_live, (new_path,))


def assert_missing_gitlink_refused(
    test, parent: Path, missing_base: str, missing_head: str, missing: str
) -> None:
    with test.assertRaises(MapError) as error:
        diff_paths(f"{missing_base}..{missing_head}", parent)
    test.assertIn(
        f"git -C {CLIENT_SUBMODULE_PATH} fetch origin {missing}",
        str(error.exception),
    )