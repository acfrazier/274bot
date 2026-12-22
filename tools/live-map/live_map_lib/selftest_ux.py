"""Selector-stripping, E2E wiring, and filtered verification tests for live_map_lib."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from live_map_lib.cells import _test_selector_from_command, list_cells, verify_cells
from live_map_lib.constants import ROOT
from live_map_lib.mapfile import load_map, validate_map
from live_map_lib.model import MapError
from live_map_lib.planning import make_plan
from live_map_lib.repocheck import check_map
from live_map_lib.report import cell_list_to_dict, format_cell_list, format_plan, plan_to_dict


class LiveMapUxTests(unittest.TestCase):
    def test_real_map_has_no_stale_globs_or_broken_test_targets(self) -> None:
        self.assertEqual(check_map(load_map(), ROOT), [])

    def test_validate_map_rejects_globs_that_match_no_file_and_missing_test_targets(self) -> None:
        cell = "one|LIVE=1 cargo test --locked -p nav --test gone -- --ignored"
        raw = {
            "live": {"globs": ["src/**"]},
            "not_live": {"globs": ["docs/**"]},
            "cover": [{"globs": ["src/lib.rs", "src/missing.rs"], "cells": [cell]}],
        }
        with tempfile.TemporaryDirectory(prefix="live-map-stale-") as temp:
            repo = Path(temp)
            (repo / "src").mkdir()
            (repo / "src/lib.rs").write_text("", encoding="utf-8")
            (repo / "nav").mkdir()
            (repo / "nav/Cargo.toml").write_text('[package]\nname = "nav"\n', encoding="utf-8")
            subprocess.run(["git", "init", "--quiet"], cwd=repo, check=True)
            validate_map(raw)
            with self.assertRaises(MapError) as error:
                validate_map(raw, repo)
            message = str(error.exception)
            self.assertIn("not_live: docs/**", message)
            self.assertIn("cover row 1: src/missing.rs", message)
            self.assertNotIn("src/lib.rs", message)
            self.assertEqual(
                check_map(raw, repo)[-1], "one: --test gone has no file in nav/tests"
            )

    def test_selector_strips_shell_redirections_and_operators(self) -> None:
        cases = (
            (
                "LIVE=1 ${ISOHOME:?} cargo test --locked -p host --test quester_upkeep_live "
                "-- --ignored --exact live_cell --nocapture --test-threads=1 "
                "2>${LIVE_EVIDENCE_DIR:?}/script-trace.log",
                "--locked -p host --test quester_upkeep_live -- --ignored --exact live_cell",
            ),
            (
                "LIVE=1 cargo test --locked -p host --test demo -- --ignored --exact one "
                "2> err.log >/dev/null <in.txt &>all.log && echo ok",
                "--locked -p host --test demo -- --ignored --exact one",
            ),
            (
                "LIVE=1 cargo test --locked -p host --test demo -- --ignored --exact one || true",
                "--locked -p host --test demo -- --ignored --exact one",
            ),
            (
                "LIVE=1 cargo test --locked -p host --test demo -- --ignored --exact one; echo done",
                "--locked -p host --test demo -- --ignored --exact one",
            ),
        )
        for command, expected in cases:
            with self.subTest(command=command):
                self.assertEqual(_test_selector_from_command(command), expected)

    def test_real_map_selectors_have_no_shell_redirection(self) -> None:
        for cell in list_cells(load_map()):
            with self.subTest(cell=cell.name):
                self.assertNotRegex(cell.selector, r"(^|\s)\d*>|<|&>|\|")

    def test_format_plan_and_list_helpers(self) -> None:
        config = load_map()
        plan = make_plan(["crates/script/src/clue/talk.rs"], config)
        rendered = format_plan(plan)
        self.assertNotIn("run each 3 times", rendered)
        self.assertIn("Required native cells (", rendered)
        self.assertEqual(plan_to_dict(plan)["uncovered"], [])

        e2e_cells = list_cells(config, "e2e.")
        count = len(e2e_cells)
        self.assertGreaterEqual(count, 13)
        self.assertIn(f"By prefix: e2e={count}", format_cell_list(e2e_cells, "e2e."))
        self.assertIn("Command:", format_cell_list(e2e_cells, "e2e.", verbose=True))
        self.assertEqual(cell_list_to_dict(e2e_cells, "e2e.")["by_prefix"], {"e2e": count})

    def test_e2e_suites_and_tui_vector_are_wired(self) -> None:
        config = load_map()
        sherlock = {
            "e2e.sherlock-challenge-talk",
            "e2e.sherlock-coordinate-wizard-combat",
            "e2e.sherlock-slider-puzzle",
            "e2e.sherlock-multilevel-or-key-search",
            "e2e.sherlock-entrana-dirty-gear",
        }
        gatherer = {
            "e2e.gatherer-mining-dirty-pack",
            "e2e.gatherer-fishing-moving-spot",
            "e2e.gatherer-woodcutting-shop-relog",
            "e2e.gatherer-hazard-multitool-upgrade",
        }
        for path, expected in (
            ("crates/script/src/clue/mod.rs", sherlock),
            ("crates/script/src/clue/talk.rs", sherlock),
            ("crates/host/tests/sherlock_e2e_live.rs", sherlock),
            ("crates/script/src/gatherer/runner.rs", gatherer),
            ("crates/host/tests/gatherer_e2e_live.rs", gatherer),
            ("crates/tui/src/vector/phosphor.rs", {"tui.live-jive-kq"}),
            ("crates/tui/src/vector/scene/draw.rs", {"tui.live-jive-kq"}),
        ):
            with self.subTest(path=path):
                plan = make_plan([path], config)
                self.assertEqual(plan.uncovered, ())
                self.assertEqual(plan.unclassified, ())
                self.assertEqual(plan.not_live, ())
                self.assertTrue(expected.issubset({cell.name for cell in plan.cells}))

    def test_verify_cells_filter_selects_subset_and_rejects_empty_filter(self) -> None:
        config = load_map()
        fake = subprocess.CompletedProcess(
            args=[], returncode=0, stdout="sample_test: test\n", stderr=""
        )
        out = StringIO()
        with patch.dict(os.environ, {"ISOHOME": sys.executable}), patch(
            "subprocess.run", return_value=fake
        ) as run_mock, redirect_stdout(out):
            self.assertEqual(verify_cells(config, "e2e.gatherer-"), 0)
        self.assertEqual(run_mock.call_count, 4)
        self.assertIn("4/4 cells select at least one test", out.getvalue())

        err = StringIO()
        with patch.dict(os.environ, {"ISOHOME": sys.executable}), redirect_stderr(err):
            self.assertEqual(verify_cells(config, "e2e.does-not-exist"), 2)
        self.assertIn("no cells match filter", err.getvalue())
