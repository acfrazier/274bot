#!/usr/bin/env python3
"""Fixture-based self-tests for the repository policy guards.

Run through `python3 -B tools/ci/policy_guards.py --self-test`; the guard
module imports this lazily so ordinary guard runs stay fast and focused.
"""

from __future__ import annotations

import json
import shutil
import tempfile
import unittest
from pathlib import Path

from policy_guards import (
    JS_SHIM_REL,
    JS_THIN_BASELINE_REL,
    KNOWN_FAILURES_REL,
    SCRIPT_JS_RUST_BASELINE_REL,
    _DASHES,
    check_branch_name,
    check_gitignore,
    check_js_thinness,
    check_known_failures,
    check_no_anyhow,
    check_script_js_rust_ratchet,
    check_versions,
    current_branch,
    measure_shim,
    scan_secrets,
    update_js_thinness,
    update_script_js_rust_ratchet,
)


class GuardTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write(self, rel: str, content: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    def test_branch_names(self) -> None:
        for good in ("dev", "main", "release/0.3.1", "bh-fix", "t4-step2b-repo-ci", "feature/js-thin"):
            self.assertEqual(check_branch_name(good), [], good)
        for bad in ("codex-fix", "claude-x", "wip/cursor-thing", "gemini-1", "qwen-2", "grok-a", "openai-b", "anthropic-c"):
            self.assertEqual(len(check_branch_name(bad)), 1, bad)
        for bad in ("release/1.0.0", "release/0.3", "release/0.3.1-rc1", "release/v0.3.1"):
            self.assertEqual(len(check_branch_name(bad)), 1, bad)

    def test_branch_from_environment(self) -> None:
        pushed = {"GITHUB_ACTIONS": "true", "GITHUB_EVENT_NAME": "push", "GITHUB_REF_TYPE": "branch", "GITHUB_REF_NAME": "dev"}
        self.assertEqual(current_branch(self.root, pushed), "dev")
        self.assertIsNone(current_branch(self.root, {**pushed, "GITHUB_EVENT_NAME": "pull_request"}))
        self.assertIsNone(current_branch(self.root, {**pushed, "GITHUB_REF_TYPE": "tag"}))

    def versions_fixture(self, workspace: str, crates: dict[str, str]) -> None:
        shutil.rmtree(self.root / "crates", ignore_errors=True)
        self.write("Cargo.toml", f'[workspace]\nmembers = []\n[workspace.package]\nversion = "{workspace}"\n')
        for name, body in crates.items():
            self.write(f"crates/{name}/Cargo.toml", f'[package]\nname = "{name}"\n{body}\n')

    def test_versions(self) -> None:
        self.versions_fixture("0.3.1", {"a": "version.workspace = true", "b": 'version = "0.3.1"'})
        self.assertEqual(check_versions(self.root), [])
        self.versions_fixture("0.3.1", {"a": 'version = "0.3.0"'})
        self.assertEqual(len(check_versions(self.root)), 1)
        self.versions_fixture("0.3.1", {"a": 'version = "1.0.0"'})
        self.assertEqual(len(check_versions(self.root)), 1)
        self.versions_fixture("0.3.1", {"a": ""})
        self.assertEqual(len(check_versions(self.root)), 1)
        self.versions_fixture("0.3.1-rc", {"a": "version.workspace = true"})
        self.assertEqual(len(check_versions(self.root)), 1)

    def test_known_failures(self) -> None:
        lanes = {"workspace"}
        good = (
            '[[failure]]\nid = "one"\nplatform = "macos"\nlane = "workspace"\ntest = "t"\nreason = "r"\n'
        )
        self.write(KNOWN_FAILURES_REL, good)
        self.assertEqual(check_known_failures(self.root, lanes), [])
        for broken in (
            good.replace('platform = "macos"', 'platform = "beos"'),
            good.replace('lane = "workspace"', 'lane = "nope"'),
            good.replace('reason = "r"\n', ""),
            good.replace('id = "one"', 'id = "One Two"'),
            good + good,
            good + 'surprise = "x"\n',
            "",
        ):
            self.write(KNOWN_FAILURES_REL, broken)
            self.assertNotEqual(check_known_failures(self.root, lanes), [], broken)

    def test_gitignore_hygiene(self) -> None:
        self.write(".gitignore", "\n".join(["/target", ".DS_Store", "/AGENTS.md", ".omp/", "docs/superpowers/",
                                            "STATE.md", "execution.md", "*.vault", "/crates/api/data/game-data/"]) + "\n")
        self.assertEqual(check_gitignore(self.root), [])
        self.write(".gitignore", "/target\n# .omp/\n")
        problems = check_gitignore(self.root)
        self.assertTrue(any("`.omp/`" in problem for problem in problems), problems)
        self.assertTrue(any("`*.vault`" in problem for problem in problems), problems)

    def test_no_anyhow(self) -> None:
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nserde = "1"\n[dev-dependencies]\nanyhow = "1"\n')
        self.assertEqual(check_no_anyhow(self.root), [])
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nanyhow = "1"\n')
        self.assertEqual(len(check_no_anyhow(self.root)), 1)
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nerr = { version = "1", package = "anyhow" }\n')
        self.assertEqual(len(check_no_anyhow(self.root)), 1)
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[target.\'cfg(unix)\'.dependencies]\nanyhow = "1"\n')
        self.assertEqual(len(check_no_anyhow(self.root)), 1)

    def test_js_thinness(self) -> None:
        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\n")
        self.write(f"{JS_SHIM_REL}/data/b.js", "export const b = 2;\n")
        _, total = measure_shim(self.root)
        self.write(JS_THIN_BASELINE_REL, json.dumps({"total_bytes": total}))
        problems, notes = check_js_thinness(self.root)
        self.assertEqual(problems, [])
        self.assertIn("headroom 0", notes[0])

        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\nexport const more = 3;\n")
        problems, _ = check_js_thinness(self.root)
        self.assertEqual(len(problems), 1)
        self.assertIn("exceeds the baseline", problems[0])

        self.write(JS_THIN_BASELINE_REL, json.dumps({"total_bytes": 10_000}))
        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\n")
        _, notes = check_js_thinness(self.root)
        self.assertTrue(any("shrank" in note for note in notes), notes)
        self.assertEqual(update_js_thinness(self.root), [])
        self.assertEqual(json.loads((self.root / JS_THIN_BASELINE_REL).read_text())["total_bytes"], total)
        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\nexport const more = 3;\n")
        self.assertEqual(len(update_js_thinness(self.root)), 1)

    def test_js_forbidden_apis(self) -> None:
        self.write(JS_THIN_BASELINE_REL, json.dumps({"total_bytes": 100_000}))
        self.write(f"{JS_SHIM_REL}/ok.js", "const prefetch = 1; prefetch(2); refetch(3); // no network\n")
        self.assertEqual(check_js_thinness(self.root)[0], [])
        for source in ("await fetch(url);", "new XMLHttpRequest();", "const m = require('x');", "eval(code);"):
            self.write(f"{JS_SHIM_REL}/bad.js", source + "\n")
            problems, _ = check_js_thinness(self.root)
            self.assertEqual(len(problems), 1, source)
            self.assertIn("bad.js:1", problems[0])

    def script_js_rust_fixture(self, extra_files=0, families=("Alpha", "Beta"), bytes_per_file=1000) -> None:
        for index in range(extra_files):
            self.write(f"crates/script-js/src/compat/extra{index}.rs", "pub fn extra() {}\n")
        self.write("crates/script-js/src/compat/alpha.rs", "impl Family for Alpha {\n}\n")
        self.write("crates/script-js/src/compat/beta.rs", "impl Family for Beta {\n}\n")
        self.write("crates/script-js/src/compat/nomachine.rs", "pub fn helper() {}\n")
        baseline = {
            "scope": "crates/script-js/src/{compat}/**/*.rs",
            "files": 3 + extra_files,
            "total_bytes": (3 + extra_files) * bytes_per_file,
            "family_impls": list(families),
        }
        self.write(SCRIPT_JS_RUST_BASELINE_REL, json.dumps(baseline))

    def test_script_js_rust_ratchet_passes(self) -> None:
        self.script_js_rust_fixture()
        problems, notes = check_script_js_rust_ratchet(self.root)
        self.assertEqual(problems, [])
        self.assertIn("baseline 3 files", notes[0])

    def test_script_js_rust_ratchet_rejects_growth(self) -> None:
        self.script_js_rust_fixture(bytes_per_file=10)
        self.write("crates/script-js/src/compat/extra.rs", "pub fn extra() {}\n")
        problems, _ = check_script_js_rust_ratchet(self.root)
        self.assertTrue(any("above the baseline" in problem for problem in problems), problems)
        self.assertTrue(any("4 gameplay .rs files" in problem for problem in problems), problems)

    def test_script_js_rust_ratchet_rejects_new_family(self) -> None:
        self.script_js_rust_fixture()
        self.write(
            "crates/script-js/src/compat/gamma.rs",
            "impl<T: Into<Vec<u8>>> /* hidden */\n    ::crate::machine::Family for nested::r#Gamma<Option<T>>\nwhere\n    T: Copy,\n{\n}\n",
        )
        problems, _ = check_script_js_rust_ratchet(self.root)
        self.assertTrue(any("`impl Family for Gamma`" in problem for problem in problems), problems)

    def test_script_js_rust_ratchet_catches_root_and_new_dirs(self) -> None:
        self.script_js_rust_fixture()
        self.write("crates/script-js/src/sneaky_root.rs", "pub fn nope() {}\n")
        problems, _ = check_script_js_rust_ratchet(self.root)
        self.assertTrue(any("4 gameplay .rs files" in problem for problem in problems), problems)

    def test_script_js_rust_ratchet_ignores_outside_directories(self) -> None:
        self.script_js_rust_fixture(families=("Alpha", "Beta", "Delta"))
        self.write("crates/script-js/src/runtime/other.rs", "impl Family for Delta {\n}\n")
        self.write("crates/script-js/src/lib.rs", "pub mod compat;\n")
        self.write("crates/script-js/src/shim/b.js", "const x = 1;\n")
        problems, _ = check_script_js_rust_ratchet(self.root)
        self.assertEqual(problems, [])

    def test_script_js_rust_ratchet_scans_all_script_js(self) -> None:
        self.script_js_rust_fixture()
        self.write("crates/script-js/src/library/other.rs", "impl Family for Outside {\n}\n")
        problems, _ = check_script_js_rust_ratchet(self.root)
        self.assertEqual(len(problems), 1)
        self.assertTrue(any("`impl Family for Outside`" in problem for problem in problems), problems)

    def test_script_js_rust_ratchet_update_moves_down_only(self) -> None:
        self.script_js_rust_fixture()
        self.assertEqual(update_script_js_rust_ratchet(self.root), [])
        baseline = json.loads((self.root / SCRIPT_JS_RUST_BASELINE_REL).read_text())
        self.assertEqual(baseline["files"], 3)
        self.assertEqual(baseline["family_impls"], ["Alpha", "Beta"])
        self.write("crates/script-js/src/compat/alpha.rs", "impl Family for Alpha {\n}\n" + "x" * 20_000 + "\n")
        problems = update_script_js_rust_ratchet(self.root)
        self.assertEqual(len(problems), 1)
        self.assertIn("refusing to raise", problems[0])
        self.write("crates/script-js/src/compat/alpha.rs", "impl Family for Alpha {\n}\n")
        self.write("crates/script-js/src/compat/beta.rs", "impl Family for Gam {\n}\n")
        problems = update_script_js_rust_ratchet(self.root)
        self.assertEqual(len(problems), 1)
        self.assertIn("refusing to add", problems[0])

    def test_script_js_rust_ratchet_rejects_bad_baseline(self) -> None:
        self.script_js_rust_fixture()
        self.write(SCRIPT_JS_RUST_BASELINE_REL, json.dumps({"files": "3", "total_bytes": 3000, "family_impls": ["Alpha"]}))
        with self.assertRaises(Exception):
            check_script_js_rust_ratchet(self.root)

    def test_secrets_scan(self) -> None:
        setup_path = "/Volumes/" + "dev-scratch/evidence"
        key = _DASHES + "BEGIN RSA PRIVATE KEY" + _DASHES
        token = "gh" + "p_" + "A" * 24
        self.write("docs/clean.md", "nothing to see; ghp_short and sk-antler are fine\n")
        self.write("src/path.rs", f'let p = "{setup_path}";\n')
        self.write("src/key.pem", key + "\n")
        self.write("src/token.txt", f"token={token}\n")
        self.write("src/binary.bin", "\0" + setup_path)
        files = ["docs/clean.md", "src/path.rs", "src/key.pem", "src/token.txt", "src/binary.bin"]
        problems, _ = scan_secrets(self.root, files, {})
        self.assertEqual(
            sorted(problems),
            ["src/key.pem:1: private-key", "src/path.rs:1: setup-path", "src/token.txt:1: github-token"],
        )
        problems, notes = scan_secrets(self.root, files, {"src/path.rs": 1, "src/key.pem": 5, "docs/clean.md": 2})
        self.assertEqual(sorted(problems), ["src/key.pem:1: private-key", "src/token.txt:1: github-token"])
        self.assertEqual(len(notes), 2)  # the unused key.pem and clean.md entries can shrink
        self.write("src/path.rs", f'let p = "{setup_path}";\nlet q = "{setup_path}";\n')
        problems, _ = scan_secrets(self.root, ["src/path.rs"], {"src/path.rs": 1})
        self.assertEqual(problems, ["src/path.rs:2: setup-path"])