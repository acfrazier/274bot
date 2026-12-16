"""Command-line self-tests for `tools/ci/comment_policy.py`."""

from __future__ import annotations

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

from comment_policy import (
    BASELINE_REL,
    collect_rust_files,
    run_check,
    run_strip,
    run_update_baseline,
)


class CliTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
        silence = contextlib.redirect_stdout(io.StringIO())
        silence.__enter__()
        self.addCleanup(silence.__exit__, None, None, None)

    def write(self, relpath: str, text: str) -> Path:
        path = self.root / relpath
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="")
        return path

    def test_check_then_strip_then_check(self) -> None:
        bad = "// narrate\nfn a() {} // t\n// SAFETY: ok\nfn b() {}\n"
        path = self.write("crates/a/src/lib.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        self.assertEqual(run_strip(self.root, []), 0)
        self.assertEqual(run_check(self.root, []), 0)
        self.assertEqual(path.read_text(encoding="utf-8"), "fn a() {}\n// SAFETY: ok\nfn b() {}\n")

    def test_skipped_directories_and_explicit_paths(self) -> None:
        bad = "// narrate\nfn a() {}\n"
        self.write("vendor/x/src/lib.rs", bad)
        self.write("crates/a/target/x.rs", bad)
        self.write("crates/script-js/schema/generated/g.rs", bad)
        self.write("crates/script-js/tests/upstream/u.rs", bad)
        self.write("crates/a/src/notes.txt", bad)
        self.write("other/o.rs", bad)
        self.assertEqual(run_check(self.root, []), 0)
        self.write("tools/t/src/main.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        self.assertEqual(run_check(self.root, ["crates"]), 0)
        self.assertEqual(run_check(self.root, ["other"]), 1)

    def test_private_doc_ratchet_baseline(self) -> None:
        bad = "/// doc\nfn a() {}\n/// doc2\nfn b() {}\n"
        self.write("crates/a/src/lib.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        baseline = {"crates/a/src/lib.rs": 2}
        self.write(BASELINE_REL, "{\n  \"crates/a/src/lib.rs\": 2\n}\n")
        self.assertEqual(run_check(self.root, []), 0)
        self.write(BASELINE_REL, "{\n  \"crates/a/src/lib.rs\": 1\n}\n")
        self.assertEqual(run_check(self.root, []), 1)

    def test_update_baseline_refuses_growth_and_lowers(self) -> None:
        self.write("crates/a/src/lib.rs", "/// doc\nfn a() {}\n/// doc2\nfn b() {}\n")
        self.write(BASELINE_REL, "{\n  \"crates/a/src/lib.rs\": 1\n}\n")
        self.assertEqual(run_update_baseline(self.root), 1)
        self.assertEqual(self.root.joinpath(BASELINE_REL).read_text(), "{\n  \"crates/a/src/lib.rs\": 1\n}\n")
        self.write(BASELINE_REL, "{\n  \"crates/a/src/lib.rs\": 2\n}\n")
        self.assertEqual(run_update_baseline(self.root), 0)
        self.assertEqual(self.root.joinpath(BASELINE_REL).read_text(), "{\n  \"crates/a/src/lib.rs\": 2\n}\n")

    def test_update_baseline_writes_current_counts(self) -> None:
        self.write("crates/a/src/lib.rs", "/// doc\nfn a() {}\n/// doc2\nfn b() {}\n")
        self.assertEqual(run_update_baseline(self.root), 0)
        self.assertEqual(
            self.root.joinpath(BASELINE_REL).read_text(),
            '{\n  "crates/a/src/lib.rs": 2\n}\n',
        )

    def test_missing_explicit_path_is_an_error(self) -> None:
        with self.assertRaises(FileNotFoundError):
            collect_rust_files(self.root, ["nowhere"])
