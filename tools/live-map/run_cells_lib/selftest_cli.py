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

    def test_missing_prefix_is_rejected(self) -> None:
        with self.assertRaises(SystemExit):
            run_cells.parse_run_args(
                ["--repo", "/tmp/repo", "--cells", "a", "--evidence", "/tmp/e"]
            )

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
        self.assertEqual(args.passes, run_cells.DEFAULT_PASSES)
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