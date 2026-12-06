"""Cell execution tests for the live-cell runner."""
from __future__ import annotations

import tempfile
import unittest
import unittest.mock
from pathlib import Path

import live_map
import run_cells


class ExecutionTests(unittest.TestCase):
    def test_never_stop_loop_continues_after_failure(self) -> None:
        cells = [
            live_map.Cell("first", "true", "--locked -p a --lib"),
            live_map.Cell("second", "true", "--locked -p b --lib"),
        ]
        calls: list[str] = []

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            cell = kwargs["cell"]
            calls.append(cell.name)
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text(f"{cell.name}\n", encoding="utf-8")
            if cell.name == "first":
                return 3, "s", "e", 0
            return 0, "s", "e", 0

        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp) / "repo"
            repo.mkdir()
            evidence = Path(temp) / "evidence"
            with unittest.mock.patch(
                f"{run_cells.__name__}.repo_head", return_value="deadbeef"
            ):
                results = run_cells.run_all(
                    cells,
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=evidence,
                        prefix="abc",
                        passes=1,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        runner=fake_runner,
                    ),
                )
                self.assertEqual(calls, ["first", "second"])
                self.assertEqual([item.exit_code for item in results], [3, 0])
                self.assertTrue((evidence / "first" / "pass1" / "receipt.txt").is_file())
                self.assertTrue((evidence / "second" / "pass1" / "receipt.txt").is_file())

    def test_each_pass_copies_cache_inside_its_evidence(self) -> None:
        cell = live_map.Cell(
            "host.fixture-cache",
            "LIVE=1 BOT_EVIDENCE_DIR=${LIVE_EVIDENCE_DIR:?} true",
            "--locked",
        )
        seen_caches: list[Path] = []

        def observe_cache(**kwargs) -> tuple[int, str, str, int]:
            env = kwargs["env"]
            cache = Path(env["BOT_CACHE_DIR"])
            self.assertEqual(cache.parent.resolve(), Path(env["LIVE_EVIDENCE_DIR"]).resolve())
            self.assertFalse(cache.is_symlink())
            data = cache / "nested" / "data.bin"
            self.assertFalse(data.is_symlink())
            self.assertEqual(data.read_bytes(), b"seed")
            data.write_bytes(b"changed in this pass")
            seen_caches.append(cache)
            kwargs["log_path"].write_text("ok\n", encoding="utf-8")
            return 0, "s", "e", 0

        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp) / "repo"
            repo.mkdir()
            evidence = Path(temp) / "evidence"
            seed_cache = evidence / cell.name / "cache-289"
            (seed_cache / "nested").mkdir(parents=True)
            seed_data = seed_cache / "nested" / "data.bin"
            seed_data.write_bytes(b"seed")
            with unittest.mock.patch(f"{run_cells.__name__}.repo_head", return_value="deadbeef"):
                results = run_cells.run_all(
                    [cell],
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=evidence,
                        prefix="abc",
                        passes=2,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        runner=observe_cache,
                    ),
                )
            self.assertEqual([item.exit_code for item in results], [0, 0])
            self.assertEqual(
                seen_caches,
                [
                    evidence / cell.name / "pass1" / "evidence" / "cache-289",
                    evidence / cell.name / "pass2" / "evidence" / "cache-289",
                ],
            )
            self.assertEqual(seed_data.read_bytes(), b"seed")

    def test_unknown_cell_is_rejected(self) -> None:
        config = live_map.validate_map(
            {
                "live": {"globs": ["src/**"]},
                "not_live": {"globs": ["docs/**"]},
                "cover": [
                    {
                        "globs": ["src/**"],
                        "cells": ["a|LIVE=1 cargo test --locked -p a --lib -- --ignored"],
                    }
                ],
            }
        )
        with self.assertRaises(live_map.MapError):
            run_cells.resolve_cells(config, ["missing"])

    def test_summary_lists_command_and_times(self) -> None:
        results = [
            run_cells.RunResult(
                cell="host.example-live",
                passed_pass=1,
                exit_code=0,
                duration_seconds=7,
                log_path=Path("/e/host.example-live/pass1/cell.log"),
                receipt_path=Path("/e/host.example-live/pass1/receipt.txt"),
                command="LIVE=1 ${ISOHOME:?} cargo test",
                start_utc="2026-10-29T10:00:00Z",
                end_utc="2026-10-29T10:00:07Z",
            )
        ]
        summary = run_cells.format_summary(
            results, repo="/repo", head="abc123", prefix="t", evidence="/e"
        )
        self.assertIn("LIVE=1 ${ISOHOME:?} cargo test", summary)
        self.assertIn("2026-10-29T10:00:00Z", summary)
        self.assertIn("2026-10-29T10:00:07Z", summary)

    def test_run_all_records_catalog_and_unpack(self) -> None:
        cells = [
            live_map.Cell("panel.state-gap-stop-live", "LIVE=1 ISOHOME_DIR=${PANEL_LIVE_HOME:?} true", "--locked"),
        ]

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("ok\n", encoding="utf-8")
            return 0, "s", "e", 0

        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp) / "repo"
            repo.mkdir()
            evidence = Path(temp) / "evidence"
            source = Path(temp) / "unpack-289"
            source.mkdir()
            (source / "config").write_text("x", encoding="utf-8")
            catalog = Path(temp) / "catalog"
            catalog.mkdir()
            with unittest.mock.patch(f"{run_cells.__name__}.repo_head", return_value="deadbeef"):
                run_cells.run_all(
                    cells,
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=evidence,
                        prefix="abc",
                        passes=1,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        catalog_root=str(catalog),
                        unpack_source=str(source),
                        runner=fake_runner,
                    ),
                )
            receipt = (evidence / "panel.state-gap-stop-live" / "pass1" / "receipt.txt").read_text(encoding="utf-8")
            self.assertIn(f"catalog_root={catalog}", receipt)
            self.assertIn("unpack_source=", receipt)
            self.assertIn(str(source), receipt)