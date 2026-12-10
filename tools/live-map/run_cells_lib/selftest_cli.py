"""Command-line argument tests for the live-cell runner."""
from __future__ import annotations

import unittest

import run_cells


class CliArgumentTests(unittest.TestCase):
    def test_cells_and_diff_are_exclusive(self) -> None:
        with self.assertRaises(SystemExit):
            run_cells.parse_run_args(
                [
                    "--repo",
                    "/tmp/repo",
                    "--cells",
                    "a",
                    "--diff",
                    "b..h",
                    "--prefix",
                    "abc",
                    "--evidence",
                    "/tmp/e",
                ]
            )

    def test_missing_prefix_and_repo_use_defaults(self) -> None:
        args = run_cells.parse_run_args(["--cells", "a", "--evidence", "/tmp/e"])
        self.assertEqual(args.repo, str(run_cells.DEFAULT_REPO))
        self.assertEqual(len(args.prefix), run_cells._PREFIX_LENGTH)
        self.assertTrue(
            all(char in run_cells._PREFIX_ALPHABET for char in args.prefix)
        )
        self.assertNotIn(args.prefix, set(run_cells._PINNED_PREFIX_CELLS.values()))

    def test_prefix_length_is_checked(self) -> None:
        with self.assertRaises(SystemExit):
            run_cells.parse_run_args(
                [
                    "--repo",
                    "/tmp/repo",
                    "--cells",
                    "a",
                    "--prefix",
                    "abcde",
                    "--evidence",
                    "/tmp/e",
                ]
            )
        self.assertEqual(
            run_cells.parse_run_args(
                [
                    "--repo",
                    "/tmp/repo",
                    "--cells",
                    "a",
                    "--prefix",
                    "abc",
                    "--evidence",
                    "/tmp/e",
                ]
            ).prefix,
            "abc",
        )

    def test_passes_and_ports_have_defaults(self) -> None:
        args = run_cells.parse_run_args(
            [
                "--repo",
                "/tmp/repo",
                "--cells",
                "a",
                "--prefix",
                "abc",
                "--evidence",
                "/tmp/e",
            ]
        )
        self.assertEqual(run_cells.DEFAULT_PASSES, 1)
        self.assertEqual(args.passes, 1)
        self.assertEqual(args.engine_game_port, run_cells.DEFAULT_ENGINE_GAME_PORT)
        self.assertEqual(args.engine_http_port, run_cells.DEFAULT_ENGINE_HTTP_PORT)
        self.assertEqual(args.quest_game_port, run_cells.DEFAULT_QUEST_GAME_PORT)
        self.assertEqual(args.quest_http_port, run_cells.DEFAULT_QUEST_HTTP_PORT)
        self.assertIsNone(args.catalog_root)
        self.assertIsNone(args.unpack_source)

    def test_new_paths_parse(self) -> None:
        args = run_cells.parse_run_args(
            [
                "--repo",
                "/tmp/repo",
                "--cells",
                "a",
                "--prefix",
                "abc",
                "--evidence",
                "/tmp/e",
                "--catalog-root",
                "/tmp/catalog",
                "--unpack-source",
                "/tmp/unpack-289",
            ]
        )
        self.assertEqual(args.catalog_root, "/tmp/catalog")
        self.assertEqual(args.unpack_source, "/tmp/unpack-289")

    def test_suite_selection_and_exclusivity(self) -> None:
        for extra in (["--cells", "a"], ["--diff", "b..h"]):
            with self.assertRaises(SystemExit):
                run_cells.parse_run_args(
                    ["--suite", "e2e.", *extra, "--evidence", "/tmp/e"]
                )
        args = run_cells.parse_run_args(
            ["--suite", "e2e.sherlock,e2e.gatherer", "--passes", "3", "--evidence", "/tmp/e"]
        )
        self.assertEqual(args.suite, "e2e.sherlock,e2e.gatherer")
        self.assertEqual(args.passes, 3)
        cells = run_cells.resolve_suite(
            run_cells.load_map_for_repo(run_cells.DEFAULT_REPO),
            ["e2e.sherlock", "e2e.gatherer"],
        )
        self.assertEqual(len(cells), 9)
        self.assertTrue(all(cell.name.startswith("e2e.") for cell in cells))
        with self.assertRaisesRegex(run_cells.live_map.MapError, "no cells match suite prefix"):
            run_cells.resolve_suite(
                run_cells.load_map_for_repo(run_cells.DEFAULT_REPO),
                ["e2e.missing-suite"],
            )