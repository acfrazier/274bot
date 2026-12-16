#!/usr/bin/env python3
"""Tests for `tree_entry.py` and the host runner's tree-contract wiring.

`tree_entry.py` is the in-tree contract: every subcommand prints one JSON
object whose first key is `"contract": 1`. These tests pin each subcommand
against the real repository tree, drive the CLI as a subprocess, and prove the
host runner (`nightly_lib/tree_contract.py`) prefers a contract tree and falls
back to the legacy readers when `tree_entry.py` is absent or unusable.

Run with the standard library only:

  python3 -B tools/nightly/test_tree_entry.py
"""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import run_nightly as rn
import tree_entry

REAL_TREE = rn.RUNNER_REPO
PY = sys.executable
CATALOG = 'const REGISTRY: &[Entry] = &[\n    Entry::new("walk"),\n];\n'
BROKEN_JSON = "print('not json')\n"
WRONG_CONTRACT = "import json\nprint(json.dumps({'contract': 2}))\n"
NONZERO_EXIT = "import sys\nsys.exit(3)\n"
MALFORMED_CELLS = ("import json\n"
                   "print(json.dumps({'contract': 1, 'cells': [1, 2]}))\n")


def make_tree(root: Path, *, entry_source: str | None = None, catalog: bool = True) -> Path:
    """A synthetic tree with a catalog and, optionally, a tree_entry.py."""
    tree = Path(root)
    if catalog:
        catalog_rs = tree / rn.CATALOG_RS
        catalog_rs.parent.mkdir(parents=True, exist_ok=True)
        catalog_rs.write_text(CATALOG, encoding="utf-8")
    if entry_source is not None:
        entry = tree / "tools" / "nightly" / "tree_entry.py"
        entry.parent.mkdir(parents=True, exist_ok=True)
        entry.write_text(entry_source, encoding="utf-8")
    return tree


def run_cli(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run([PY, str(HERE / "tree_entry.py"), *args],
                          capture_output=True, text=True, cwd=HERE)


class TreeEntryFunctionTests(unittest.TestCase):
    """Each subcommand function against the real repository tree."""

    def test_describe_reports_frontends_and_caps(self):
        data = tree_entry.describe(REAL_TREE)
        self.assertEqual(data["frontends"]["tui"],
                         {"package": "tui", "bin": "tui-harness",
                          "features": ["scenario-luau", "live-harness"]})
        self.assertEqual(data["frontends"]["panel"],
                         {"package": "panel", "bin": "panel-harness",
                          "features": ["scenario-luau", "live-harness"]})
        self.assertEqual(data["cell_caps_s"], {"jive_kbd": 3600, "quester_queue": 7500})
        # This tree's generator reads the exact engine/content roots alone, so
        # the additive contract field frees the runner from staging RS2B0T.
        self.assertIs(data["build_uses_catalog"], False)

    def test_describe_omits_features_a_tree_does_not_declare(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = tree_entry.describe(make_tree(Path(tmp), catalog=False))
        self.assertEqual(data["frontends"]["tui"]["features"], [])
        self.assertEqual(data["frontends"]["panel"]["features"], [])

    def test_cells_match_the_legacy_reader_on_the_real_tree(self):
        self.assertEqual(tree_entry.cells(REAL_TREE), rn.catalog_cells(REAL_TREE))
        self.assertIn("walk", tree_entry.cells(REAL_TREE))

    def test_data_plan_names_the_nav_outputs(self):
        for revision in ("274", "289"):
            plan = tree_entry.data_plan(REAL_TREE, revision)
            self.assertEqual(plan["required_outputs"],
                             [f"target/local-data/nav/{revision}/274bot.navpack",
                              f"target/local-data/nav/{revision}/274bot.navflags"])

    def test_lanes_carry_the_canonical_names_and_args(self):
        lanes = tree_entry.lanes(REAL_TREE)
        names = [lane["name"] for lane in lanes]
        for canonical in ("build", "clippy", "test-workspace", "test-tui-memory"):
            self.assertIn(canonical, names)
        build = next(lane for lane in lanes if lane["name"] == "build")
        self.assertIn("--locked", build["args"])


class TreeEntryCliTests(unittest.TestCase):
    """The CLI as a subprocess: one JSON object, contract first, --tree honoured."""

    def test_describe_cli_puts_contract_first(self):
        proc = run_cli("describe", "--tree", str(REAL_TREE))
        self.assertEqual(proc.returncode, 0, proc.stderr)
        data = json.loads(proc.stdout)
        self.assertEqual(list(data)[0], "contract")
        self.assertEqual(data["contract"], 1)

    def test_cells_cli_returns_the_catalog(self):
        proc = run_cli("cells", "--tree", str(REAL_TREE))
        data = json.loads(proc.stdout)
        self.assertEqual(data["contract"], 1)
        self.assertEqual(data["cells"], rn.catalog_cells(REAL_TREE))

    def test_data_plan_cli_needs_a_revision(self):
        proc = run_cli("data-plan", "--tree", str(REAL_TREE), "--revision", "289")
        data = json.loads(proc.stdout)
        self.assertEqual(data["required_outputs"][0], "target/local-data/nav/289/274bot.navpack")
        missing = run_cli("data-plan", "--tree", str(REAL_TREE))
        self.assertNotEqual(missing.returncode, 0)

    def test_lanes_cli_returns_lane_specs(self):
        proc = run_cli("lanes", "--tree", str(REAL_TREE))
        data = json.loads(proc.stdout)
        self.assertEqual(data["contract"], 1)
        self.assertTrue(data["lanes"])
        self.assertTrue(all("name" in lane and "args" in lane for lane in data["lanes"]))

    def test_unknown_subcommand_fails(self):
        self.assertNotEqual(run_cli("nonsense").returncode, 0)


class TreeContractHelperTests(unittest.TestCase):
    """The host runner prefers a contract tree and falls back when it cannot."""

    def test_contract_tree_answers_every_subcommand(self):
        self.assertEqual(rn.tree_contract_version(REAL_TREE), 1)
        self.assertEqual(rn.tree_describe(REAL_TREE)["contract"], 1)
        self.assertEqual(rn.tree_cells(REAL_TREE), rn.catalog_cells(REAL_TREE))
        self.assertIsNotNone(rn.tree_data_plan(REAL_TREE, "289"))
        self.assertIsNotNone(rn.tree_lanes(REAL_TREE))

    def test_legacy_tree_falls_back_to_the_readers(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp))
            self.assertEqual(rn.tree_contract_version(tree), "legacy")
            self.assertIsNone(rn.tree_describe(tree))
            self.assertEqual(rn.tree_cells(tree), ["walk"])
            self.assertIsNone(rn.tree_data_plan(tree, "289"))
            self.assertIsNone(rn.tree_lanes(tree))
            self.assertEqual(rn.tree_required_outputs(tree, "289"),
                             ["target/local-data/nav/289/274bot.navpack",
                              "target/local-data/nav/289/274bot.navflags"])

    def test_build_uses_catalog_defaults_and_explicit_false(self):
        # A describe predating the field (the e73ffd150/bbed53c22 contract-v1
        # shape) and a legacy tree both still read the catalog; only an explicit
        # False frees a tree from staging RS2B0T.
        older = ("import json\n"
                 "print(json.dumps({'contract': 1, 'frontends': {}, 'cell_caps_s': {}}))\n")
        current = ("import json\n"
                   "print(json.dumps({'contract': 1, 'build_uses_catalog': False}))\n")
        affirmative = ("import json\n"
                       "print(json.dumps({'contract': 1, 'build_uses_catalog': True}))\n")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertTrue(rn.tree_build_uses_catalog(make_tree(root / "legacy")))
            self.assertTrue(rn.tree_build_uses_catalog(
                make_tree(root / "older", entry_source=older)))
            self.assertTrue(rn.tree_build_uses_catalog(
                make_tree(root / "affirmative", entry_source=affirmative)))
            self.assertFalse(rn.tree_build_uses_catalog(
                make_tree(root / "current", entry_source=current)))
        self.assertFalse(rn.tree_build_uses_catalog(REAL_TREE))

    def test_unusable_entrypoints_fail_closed(self):
        for source in (BROKEN_JSON, WRONG_CONTRACT, NONZERO_EXIT):
            with self.subTest(source=source), tempfile.TemporaryDirectory() as tmp:
                tree = make_tree(Path(tmp), entry_source=source)
                for reader in (rn.tree_describe, rn.tree_contract_version, rn.tree_cells):
                    with self.subTest(reader=reader.__name__), self.assertRaises(RuntimeError):
                        reader(tree)

    def test_frontend_builds_read_contract_then_manifests(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp), catalog=False)
            (tree / "crates" / "tui").mkdir(parents=True)
            (tree / "crates" / "tui" / "Cargo.toml").write_text(
                '[features]\nscenario-luau = ["frontend-core/scenario-luau"]\n', encoding="utf-8")
            self.assertEqual(rn.frontend_builds(tree, ["tui", "panel"]),
                             {"tui": ("tui-play", ["scenario-luau"]), "panel": ("panel-play", [])})
        self.assertEqual(rn.frontend_builds(REAL_TREE, ["tui", "panel"]),
                         {"tui": ("tui-harness", ["scenario-luau", "live-harness"]),
                          "panel": ("panel-harness", ["scenario-luau", "live-harness"])})

    def test_cargo_frontends_builds_the_harness_binaries_this_tree_describes(self):
        seen = []
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(rn, "run", side_effect=lambda cmd, **kw: seen.append(cmd)):
            bins = rn.cargo_frontends(REAL_TREE, {}, Path(tmp) / "build.log", ["tui", "panel"], 60)
        self.assertEqual(bins, {"tui": "tui-harness", "panel": "panel-harness"})
        self.assertEqual(
            seen,
            [["cargo", "build", "--locked", "--release", "--features",
              "tui/scenario-luau,tui/live-harness,panel/scenario-luau,panel/live-harness",
              "-p", "tui", "--bin", "tui-harness", "-p", "panel", "--bin", "panel-harness"]],
        )

    def test_frontend_builds_keep_an_older_contract_trees_play_binary(self):
        entry = ("import json\n"
                 "print(json.dumps({'contract': 1, 'frontends': {"
                 "'tui': {'package': 'tui', 'bin': 'tui-play', 'features': ['scenario-luau']}}}))\n")
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp), entry_source=entry)
            self.assertEqual(rn.frontend_builds(tree, ["tui"]), {"tui": ("tui-play", ["scenario-luau"])})
            with self.assertRaisesRegex(RuntimeError, "broken tree contract"):
                rn.frontend_builds(tree, ["panel"])

    def test_tree_required_outputs_prefer_the_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            entry = ("import json\n"
                     "print(json.dumps({'contract': 1, 'required_outputs': ['custom/nav.pack']}))\n")
            tree = make_tree(Path(tmp), entry_source=entry)
            self.assertEqual(rn.tree_required_outputs(tree, "289"), ["custom/nav.pack"])

    def test_lane_list_uses_the_contract_lanes_when_present(self):
        entry = ("import json\n"
                 "print(json.dumps({'contract': 1, 'lanes': ["
                 "{'name': 'custom-lane', 'args': ['test', '--locked']}]}))\n")
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp), entry_source=entry)
            lanes = rn.lane_list(tree)
        self.assertEqual([name for name, _args, _extra in lanes], ["custom-lane"])
        self.assertEqual(lanes[0][1], ["test", "--locked"])

    def test_lane_list_falls_back_without_a_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp))
            lanes = rn.lane_list(tree)
        names = [name for name, _args, _extra in lanes]
        self.assertIn("build", names)
        self.assertIn("test-workspace", names)

    def test_malformed_cell_names_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp), entry_source=MALFORMED_CELLS)
            with self.assertRaises(RuntimeError):
                rn.tree_cells(tree)

    def test_missing_tree_records_no_contract(self):
        self.assertIsNone(rn.tree_contract_version(None))

    def test_cell_caps_come_from_the_tree_contract(self):
        entry = ("import json\n"
                 "print(json.dumps({'contract': 1, 'cell_caps_s': {'walk': 4242}}))\n")
        with tempfile.TemporaryDirectory() as tmp:
            tree = make_tree(Path(tmp), entry_source=entry)
            with mock.patch.object(rn, "TREE_CELL_CAPS_S", {}):
                rn.load_tree_contract({"tree": tree})
                self.assertEqual(rn.cell_cap_s("walk"), 4242)
                self.assertEqual(rn.cell_cap_s("other"), rn.CELL_CAP_S)


class TreeContractSummaryTests(unittest.TestCase):
    """run_branch records tree_contract: 1 for a contract tree, "legacy" otherwise."""

    def run_summary(self, root: Path, entry_source: str | None, extra_patches=()) -> tuple:
        def fake_update_tree(_branch, tree, _build_log):
            make_tree(tree, entry_source=entry_source)
            return "c" * 40, "c" * 9

        patches = [
            mock.patch.object(rn, "ROOT", root),
            mock.patch.object(rn, "STEPS", ["tui"]),
            mock.patch.object(rn, "FRESH_TREES", False),
            mock.patch.object(rn, "REQUIRE_CONSOLE", False),
            mock.patch.object(rn, "ENGINE_MODE", "remote"),
            mock.patch.object(rn, "update_tree", fake_update_tree),
            mock.patch.object(rn, "log", lambda _message: None),
            *extra_patches,
        ]
        for patch in patches:
            patch.start()
        try:
            run_dir = rn.run_branch("dev", 1, None, None, unavailable="probe reason",
                                    summary_only=True)
        finally:
            for patch in reversed(patches):
                patch.stop()
        summary = json.loads((run_dir / "summary.json").read_text(encoding="utf-8"))
        return summary, run_dir

    def test_a_legacy_tree_records_the_legacy_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary, _run_dir = self.run_summary(Path(tmp), None)
        self.assertEqual(summary["tree_contract"], "legacy")

    def test_a_contract_tree_records_contract_one(self):
        source = (HERE / "tree_entry.py").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            summary, _run_dir = self.run_summary(Path(tmp), source)
        self.assertEqual(summary["tree_contract"], 1)

    def test_a_broken_entry_fails_the_branch_not_the_night(self):
        # Every subcommand exits 3: run_branch must not raise; the branch gets
        # a complete FAIL summary and the night moves on to the next branch.
        with tempfile.TemporaryDirectory() as tmp:
            summary, run_dir = self.run_summary(Path(tmp), NONZERO_EXIT)
            self.assertTrue((run_dir / "summary.md").is_file())
            self.assertTrue((run_dir / "DONE").is_file())
        self.assertFalse(summary["build"]["ok"])
        self.assertEqual(summary["tree_contract"], "broken")
        self.assertIn("broken tree contract", summary["build"]["error"])

    def test_operator_caps_win_over_the_contract_caps(self):
        # The tree contract declares jive_kbd=3600 and quester_queue=7500 (the
        # real tree_entry.py); the operator override lifts jive_kbd to 4000 and
        # summary.json records the effective caps.
        source = (HERE / "tree_entry.py").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            summary, _run_dir = self.run_summary(
                Path(tmp), source,
                extra_patches=(mock.patch.object(rn, "TREE_CELL_CAPS_S", {}),
                               mock.patch.object(rn, "OPERATOR_CELL_CAPS_S", {"jive_kbd": 4000})))
        self.assertEqual(summary["cell_caps_s"]["jive_kbd"], 4000)
        self.assertEqual(summary["cell_caps_s"]["quester_queue"], 7500)


if __name__ == "__main__":
    unittest.main()