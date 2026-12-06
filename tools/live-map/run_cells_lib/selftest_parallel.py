"""Parallel execution, precompile, and prefix-allocation tests."""
from __future__ import annotations

import tempfile
import threading
import time
import unittest
import unittest.mock
from pathlib import Path

import live_map
import run_cells


class ParallelTests(unittest.TestCase):
    def _assert_receipt_prefixes(self, evidence, accounts) -> None:
        for cell_name, primary, partner in accounts:
            receipt = (
                evidence / cell_name / "pass1" / "receipt.txt"
            ).read_text(encoding="utf-8")
            self.assertIn(f"prefix={primary}\n", receipt)
            if partner is not None:
                self.assertIn(f"partner_prefix={partner}\n", receipt)

    def test_parallel_run_all_overlaps_and_uses_unique_prefixes(self) -> None:
        cells = [
            live_map.Cell("cell-primary", "LIVE=1 ${ISOHOME:?} true", "true"),
            live_map.Cell(
                "cell-pair",
                "LIVE=1 BOT_LIVE_PARTNER_NAME_PREFIX=${BOT_LIVE_PARTNER_NAME_PREFIX:?} "
                "${ISOHOME:?} true",
                "true",
            ),
        ]
        barrier = threading.Barrier(2)
        lock = threading.Lock()
        accounts: list[tuple[str, str, str | None]] = []

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            cell = kwargs["cell"]
            env = kwargs["env"]
            primary = env["BOT_LIVE_NAME_PREFIX"]
            partner = env.get("BOT_LIVE_PARTNER_NAME_PREFIX")
            with lock:
                accounts.append((cell.name, primary, partner))
            barrier.wait(timeout=3)
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("ok\n", encoding="utf-8")
            return 0, "start", "end", 1

        with tempfile.TemporaryDirectory(prefix="run-cells-parallel-prefix-") as temp:
            root = Path(temp)
            repo = root / "repo"
            repo.mkdir()
            evidence = root / "evidence"
            with unittest.mock.patch(
                f"{run_cells.__name__}.repo_head", return_value="deadbeef"
            ):
                results = run_cells.run_all(
                    cells,
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=evidence,
                        prefix="base",
                        passes=1,
                        jobs=2,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        partner_prefix="pair",
                        runner=fake_runner,
                    ),
                )

            self.assertEqual([result.exit_code for result in results], [0, 0])
            primary_prefixes = [primary for _, primary, _ in accounts]
            self.assertEqual(
                len({prefix.casefold() for prefix in primary_prefixes}),
                len(primary_prefixes),
            )
            partner_prefixes = [
                partner for _, _, partner in accounts if partner is not None
            ]
            self.assertEqual(len(partner_prefixes), 1)
            all_prefixes = primary_prefixes + partner_prefixes
            self.assertTrue(
                all(
                    len(prefix) == run_cells._PREFIX_LENGTH
                    and all(character in run_cells._PREFIX_ALPHABET for character in prefix)
                    for prefix in all_prefixes
                )
            )
            self.assertEqual(
                len({prefix.casefold() for prefix in all_prefixes}),
                len(all_prefixes),
            )
            deterministic_names = [
                f"{prefix}{role}000123"
                for prefix in all_prefixes
                for role in ("a", "b")
            ]
            self.assertEqual(len(set(deterministic_names)), len(deterministic_names))
            self._assert_receipt_prefixes(evidence, accounts)

    def test_parallel_worker_error_does_not_abort_other_cells(self) -> None:
        cells = [
            live_map.Cell("cell-fails", "${ISOHOME:?} true", "true"),
            live_map.Cell("cell-succeeds", "${ISOHOME:?} true", "true"),
        ]
        completed: list[str] = []

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            cell_name = kwargs["cell"].name
            completed.append(cell_name)
            if cell_name == "cell-fails":
                raise RuntimeError("runner failed")
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("ok\n", encoding="utf-8")
            return 0, "start", "end", 1

        with tempfile.TemporaryDirectory(prefix="run-cells-parallel-error-") as temp:
            root = Path(temp)
            repo = root / "repo"
            repo.mkdir()
            with unittest.mock.patch(
                f"{run_cells.__name__}.repo_head", return_value="deadbeef"
            ):
                results = run_cells.run_all(
                    cells,
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=root / "evidence",
                        prefix="base",
                        passes=1,
                        jobs=2,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        runner=fake_runner,
                    ),
                )

        self.assertCountEqual(completed, ["cell-fails", "cell-succeeds"])
        self.assertEqual(
            [(result.cell, result.exit_code) for result in results],
            [("cell-fails", 1), ("cell-succeeds", 0)],
        )

    def test_parallel_summary_file_keeps_selected_cell_order(self) -> None:
        cells = [
            live_map.Cell("slow-first", "${ISOHOME:?} true", "true"),
            live_map.Cell("fast-second", "${ISOHOME:?} true", "true"),
        ]

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            if kwargs["cell"].name == "slow-first":
                time.sleep(0.05)
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("ok\n", encoding="utf-8")
            return 0, "start", "end", 1

        with tempfile.TemporaryDirectory(prefix="run-cells-parallel-summary-") as temp:
            root = Path(temp)
            repo = root / "repo"
            repo.mkdir()
            evidence = root / "evidence"
            with unittest.mock.patch(
                f"{run_cells.__name__}.repo_head", return_value="deadbeef"
            ):
                results = run_cells.run_all(
                    cells,
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=evidence,
                        prefix="base",
                        passes=1,
                        jobs=2,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        runner=fake_runner,
                    ),
                )
            summary = run_cells.format_summary(
                results,
                repo=str(repo),
                head="deadbeef",
                prefix="base",
                evidence=str(evidence),
            )
            summary_path = evidence / "summary.txt"
            summary_path.write_text(summary + "\n", encoding="utf-8")
            written = summary_path.read_text(encoding="utf-8")

        self.assertLess(written.index("| slow-first |"), written.index("| fast-second |"))

    def test_parallel_exclusive_cell_does_not_overlap_other_cells(self) -> None:
        exclusive = "host.upstream-e2e-adopted"
        cells = [
            live_map.Cell("ordinary-a", "${ISOHOME:?} true", "true"),
            live_map.Cell(exclusive, "${ISOHOME:?} true", "true"),
            live_map.Cell("ordinary-b", "${ISOHOME:?} true", "true"),
        ]
        lock = threading.Lock()
        active: set[str] = set()
        violations: list[str] = []

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            name = kwargs["cell"].name
            with lock:
                if name == exclusive and active:
                    violations.extend(sorted(active))
                if name != exclusive and exclusive in active:
                    violations.append(name)
                active.add(name)
            time.sleep(0.03)
            with lock:
                active.remove(name)
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("ok\n", encoding="utf-8")
            return 0, "start", "end", 1

        with tempfile.TemporaryDirectory(prefix="run-cells-parallel-exclusive-") as temp:
            root = Path(temp)
            repo = root / "repo"
            repo.mkdir()
            with unittest.mock.patch(
                f"{run_cells.__name__}.repo_head", return_value="deadbeef"
            ):
                results = run_cells.run_all(
                    cells,
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=root / "evidence",
                        prefix="base",
                        passes=1,
                        jobs=3,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                        runner=fake_runner,
                    ),
                )

        self.assertEqual(violations, [])
        self.assertEqual([result.exit_code for result in results], [0, 0, 0])

    def test_parallel_keyboard_interrupt_stops_pending_cells(self) -> None:
        cells = [
            live_map.Cell(name, "${ISOHOME:?} true", "true")
            for name in ("first", "second", "pending-a", "pending-b")
        ]
        lock = threading.Lock()
        started: list[str] = []
        started_two = threading.Event()
        release = threading.Event()

        def fake_runner(**kwargs) -> tuple[int, str, str, int]:
            name = kwargs["cell"].name
            with lock:
                started.append(name)
                if len(started) == 2:
                    started_two.set()
            release.wait(timeout=3)
            log_path = kwargs["log_path"]
            log_path.parent.mkdir(parents=True, exist_ok=True)
            log_path.write_text("ok\n", encoding="utf-8")
            return 0, "start", "end", 1

        def interrupt_as_completed(futures):
            self.assertTrue(started_two.wait(timeout=3))
            release_timer = threading.Timer(0.1, release.set)
            release_timer.daemon = True
            release_timer.start()
            raise KeyboardInterrupt

        with tempfile.TemporaryDirectory(prefix="run-cells-parallel-interrupt-") as temp:
            root = Path(temp)
            repo = root / "repo"
            repo.mkdir()
            with (
                unittest.mock.patch(
                    f"{run_cells.__name__}.repo_head", return_value="deadbeef"
                ),
                unittest.mock.patch(
                    f"{run_cells.__name__}.concurrent.futures.as_completed",
                    side_effect=interrupt_as_completed,
                ),
            ):
                with self.assertRaises(KeyboardInterrupt):
                    run_cells.run_all(
                        cells,
                        run_cells.RunOptions(
                            repo=repo,
                            evidence_root=root / "evidence",
                            prefix="base",
                            passes=1,
                            jobs=2,
                            engine_game_port=1,
                            engine_http_port=2,
                            quest_game_port=3,
                            quest_http_port=4,
                            defaults={},
                            runner=fake_runner,
                        ),
                    )

        self.assertCountEqual(started, ["first", "second"])

    def test_precompile_failure_tail_is_written_to_cell_log(self) -> None:
        cell = live_map.Cell(
            "cargo-precompile-fails",
            "${ISOHOME:?} cargo test --locked -p host-play --test sample",
            "--locked -p host-play --test sample",
        )

        def fail_precompile(*args, **kwargs):
            kwargs["stdout"].write(
                "".join(f"precompile line {line}\n" for line in range(100))
            )
            return unittest.mock.Mock(returncode=1)

        with tempfile.TemporaryDirectory(prefix="run-cells-precompile-failure-") as temp:
            root = Path(temp)
            repo = root / "repo"
            repo.mkdir()
            evidence = root / "evidence"
            with (
                unittest.mock.patch(
                    f"{run_cells.__name__}.repo_head", return_value="deadbeef"
                ),
                unittest.mock.patch(
                    f"{run_cells.__name__}.subprocess.run", side_effect=fail_precompile
                ),
            ):
                results = run_cells.run_all(
                    [cell],
                    run_cells.RunOptions(
                        repo=repo,
                        evidence_root=evidence,
                        prefix="base",
                        passes=1,
                        jobs=2,
                        engine_game_port=1,
                        engine_http_port=2,
                        quest_game_port=3,
                        quest_http_port=4,
                        defaults={},
                    ),
                )

            self.assertEqual([result.exit_code for result in results], [1])
            log = (
                evidence / cell.name / "pass1" / "cell.log"
            ).read_text(encoding="utf-8")

            precompile_logs = list((evidence / "precompile").glob("*.log"))
            self.assertEqual(len(precompile_logs), 1)
            self.assertIn(f"full log: {precompile_logs[0]}", log)
            self.assertIn("precompile line 20", log)
            self.assertIn("precompile line 99", log)
            self.assertNotIn("precompile line 19", log)

    def test_precompile_skips_compound_shell_commands(self) -> None:
        self.assertIsNone(
            run_cells._cargo_test_precompile(
                "python3 tools/check.py && cargo test --locked -p host-play"
            )
        )
        self.assertIsNone(
            run_cells._cargo_test_precompile(
                "cd vendor/fr-client-rust && cargo test --locked -p client"
            )
        )
        self.assertIsNotNone(
            run_cells._cargo_test_precompile(
                "${ISOHOME:?} nice -n 10 cargo test --locked -p host-play --test sample"
            )
        )

    def test_derived_prefixes_ignore_case_when_checking_collisions(self) -> None:
        first = run_cells._derived_prefix("base", "cell", "primary", set())
        second = run_cells._derived_prefix("base", "cell", "primary", {first.upper()})
        self.assertEqual(run_cells._PREFIX_SPACE, 46_656)
        for prefix in (first, second):
            self.assertEqual(len(prefix), run_cells._PREFIX_LENGTH)
            self.assertTrue(all(character in run_cells._PREFIX_ALPHABET for character in prefix))
        self.assertNotEqual(first.casefold(), second.casefold())

    def test_gatherer_prefix_cells_use_reserved_prefix(self) -> None:
        names = (
            "host.gatherer-park-relog",
            "host.gatherer-park-resume",
            "host.gatherer-tool-buy-axe-wear",
            "host.gatherer-tool-buy-harpoon",
            "host.gatherer-tool-buy-no-coins",
        )
        cells = [
            live_map.Cell(name, "${ISOHOME:?} true", "true") for name in names
        ]

        self.assertEqual(
            run_cells._cell_prefixes(cells, "base", None, jobs=2),
            [("gsh", None) for _ in names],
        )
        self.assertTrue(all(run_cells.is_exclusive_cell(cell) for cell in cells))