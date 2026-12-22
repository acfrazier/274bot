"""Pre-flight binding tests for the live-cell runner."""
from __future__ import annotations

import io
import json
import os
import shlex
import subprocess
import tempfile
import unittest
import unittest.mock
from pathlib import Path

import live_map
import run_cells


class PrerequisiteBindingTests(unittest.TestCase):
    def prerequisite_cells(self) -> list[live_map.Cell]:
        cells = [
            cell for cell in run_cells.cell_names(live_map.load_map()).values()
            if " nav_prereq_live " in cell.command
            and "${WORLD_ENGINE_DIR:?}" in cell.command
        ]
        self.assertEqual(len(cells), 12)
        return cells

    def prerequisite_env(
        self,
        cell: live_map.Cell,
        game_port: int,
        http_port: int,
        defaults: dict[str, str] | None = None,
    ) -> tuple[dict[str, str], str]:
        request = run_cells.CellEnvRequest(
            cell_name=cell.name,
            cell_command=cell.command,
            prefix="abc",
            live_evidence_dir="/e/cell/pass1/evidence",
            bot_cache_dir="/e/cell/cache-289",
            client_unpack_dir="/e/cell/client-unpack",
            bot_unpack_dir="/e/cell/client-unpack",
            panel_home="/e/cell/pass1/panel-home",
            repo=str(run_cells.RUNNER_DIR.parents[1]),
            engine_game_port=game_port,
            engine_http_port=http_port,
            quest_game_port=run_cells.DEFAULT_QUEST_GAME_PORT,
            quest_http_port=run_cells.DEFAULT_QUEST_HTTP_PORT,
            defaults=defaults,
        )
        return run_cells.build_cell_env(request)

    def _assert_engine_binding(self, cell, name, game_port, http_port, configured, inherited):
        with unittest.mock.patch.dict(
            os.environ, configured if inherited else {}, clear=True
        ):
            env, command = self.prerequisite_env(
                cell, game_port, http_port,
                None if inherited else configured,
            )
        expected = configured[f"ENGINE_{name}_DIR"]
        self.assertEqual(env["WORLD_ENGINE_DIR"], expected)
        assignments = [
            token for token in shlex.split(command)
            if token.startswith((
                "WORLD_ENGINE_DIR=", "WORLD_GAME_PORT=", "WORLD_HTTP_PORT="
            ))
        ]
        expanded = subprocess.run(
            ["bash", "-c", "; ".join(assignments)
             + '; printf "%s\\n" "$WORLD_ENGINE_DIR"'
             + ' "$WORLD_GAME_PORT" "$WORLD_HTTP_PORT"'],
            env=env, capture_output=True, text=True, check=False,
        )
        self.assertEqual(expanded.returncode, 0, expanded.stderr)
        self.assertEqual(
            expanded.stdout.splitlines(),
            [expected, str(game_port), str(http_port)],
        )

    def _assert_all_engine_bindings(self, cell, endpoints, configured):
        for name, game_port, http_port in endpoints:
            for inherited in (True, False):
                with self.subTest(cell=cell.name, engine=name, inherited=inherited):
                    self._assert_engine_binding(
                        cell, name, game_port, http_port, configured, inherited
                    )

    def test_all_prerequisites_bind_the_selected_engine_directory(self) -> None:
        endpoints = (("A", 44594, 1080), ("Q", 44694, 1180), ("L", 47594, 3080))
        with tempfile.TemporaryDirectory() as temp:
            configured = {}
            for name, _, _ in endpoints:
                directory = Path(temp) / f"engine {name}"
                directory.mkdir()
                configured[f"ENGINE_{name}_DIR"] = str(directory)
            for cell in self.prerequisite_cells():
                self._assert_all_engine_bindings(cell, endpoints, configured)

    def _assert_non_world_untouched(self, cell, caller_value, ports, temp):
        configured = {"ENGINE_A_DIR": temp, "ENGINE_Q_DIR": temp}
        if caller_value is not None:
            configured["WORLD_ENGINE_DIR"] = caller_value
        with unittest.mock.patch.dict(os.environ, configured, clear=True):
            env, _ = self.prerequisite_env(cell, *ports)
        if caller_value is None:
            self.assertNotIn("WORLD_ENGINE_DIR", env)
        else:
            self.assertEqual(env["WORLD_ENGINE_DIR"], caller_value)

    def _assert_non_world_for_cell(self, cell, temp):
        for caller_value in (None, "", "/caller/engine"):
            for ports in ((44594, 1080), (50000, 50001)):
                with self.subTest(cell=cell.name, caller=caller_value, ports=ports):
                    self._assert_non_world_untouched(cell, caller_value, ports, temp)

    def test_non_world_engine_cells_leave_world_engine_dir_untouched(self) -> None:
        cells = run_cells.resolve_cells(live_map.load_map(), [
            "host.receipt-377-cook-raster-live",
            "nav.essence-follow",
            "host.nav-arrival-live",
            "host.quest-watch-seed-engine-q",
            "host.npc-hop-engine-b",
        ])
        with tempfile.TemporaryDirectory() as temp:
            for cell in cells:
                self._assert_non_world_for_cell(cell, temp)

    def _assert_shell_expansion(self, expansion, temp):
        cell = live_map.Cell("engine", f'printf "%s" "{expansion}"', "")
        with unittest.mock.patch.dict(
            os.environ, {"ENGINE_A_DIR": temp}, clear=True
        ):
            env, command = self.prerequisite_env(cell, 44594, 1080)
        expanded = subprocess.run(
            ["bash", "-c", command], env=env,
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(expanded.returncode, 0, expanded.stderr)
        self.assertEqual(expanded.stdout, temp)

    def test_world_engine_shell_expansions_bind_the_selected_directory(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            for expansion in (
                "$WORLD_ENGINE_DIR", "${WORLD_ENGINE_DIR}", "${WORLD_ENGINE_DIR:?}",
            ):
                with self.subTest(expansion=expansion):
                    self._assert_shell_expansion(expansion, temp)

    def _assert_engine_b_fallback(self, cell, prerequisite, engine_b, temp, repo, isohome):
        configured = {"ENGINE_A_DIR": temp, "ISOHOME": str(isohome)}
        if engine_b is not None:
            configured["ENGINE_B_DIR"] = engine_b
        with (
            unittest.mock.patch.dict(os.environ, configured, clear=True),
            unittest.mock.patch("sys.stdout", new_callable=io.StringIO) as stream,
        ):
            run_cells.require_configured_paths([cell])
            defaults = run_cells.host_defaults(repo)
            env, _ = self.prerequisite_env(cell, 44594, 1080, defaults)
            self.assertEqual(env["ENGINE_B_DIR"], temp)
            self.assertNotIn("WORLD_ENGINE_DIR", env)
            with self.assertRaisesRegex(
                live_map.MapError, "ENGINE_B_DIR is required.*45594/2080"
            ):
                self.prerequisite_env(prerequisite, 45594, 2080, defaults)
            evidence = repo / "not-created"
            result = run_cells.main([
                "--repo", str(run_cells.RUNNER_DIR.parents[1]),
                "--cells", cell.name, "--prefix", "abc",
                "--evidence", str(evidence), "--dry-run",
            ])
        self.assertEqual(result, 0)
        record = json.loads(stream.getvalue())
        self.assertEqual(record["cell"], cell.name)
        self.assertNotIn("WORLD_ENGINE_DIR", record["env"])
        self.assertFalse(evidence.exists())

    def test_engine_b_client_fallback_does_not_configure_its_endpoint(self) -> None:
        cell = run_cells.resolve_cells(live_map.load_map(), ["host.npc-hop-engine-b"])[0]
        prerequisite = self.prerequisite_cells()[0]
        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp)
            isohome = repo / "isohome"
            isohome.write_text("#!/bin/sh\nexit 99\n", encoding="utf-8")
            isohome.chmod(0o700)
            for engine_b in (None, ""):
                with self.subTest(engine_b=engine_b):
                    self._assert_engine_b_fallback(
                        cell, prerequisite, engine_b, temp, repo, isohome
                    )
            engine_b_dir = repo / "engine-b"
            engine_b_dir.mkdir()
            with unittest.mock.patch.dict(
                os.environ, {"ENGINE_A_DIR": temp, "ENGINE_B_DIR": str(engine_b_dir)},
                clear=True,
            ):
                env, _ = self.prerequisite_env(
                    prerequisite, 45594, 2080, run_cells.host_defaults(repo)
                )
            self.assertEqual(env["WORLD_ENGINE_DIR"], str(engine_b_dir))

    def _assert_override_wins(self, cell, game_port, http_port):
        with unittest.mock.patch.dict(
            os.environ, {"WORLD_ENGINE_DIR": "/caller/engine"}, clear=True
        ):
            env, _ = self.prerequisite_env(
                cell, game_port, http_port,
                {"WORLD_ENGINE_DIR": "/default/engine", "ENGINE_A_DIR": "/other"},
            )
        self.assertEqual(env["WORLD_ENGINE_DIR"], "/caller/engine")

    def test_prerequisite_engine_directory_override_wins(self) -> None:
        for cell in self.prerequisite_cells():
            for game_port, http_port in ((44594, 1080), (44694, 1180), (47594, 3080), (50000, 50001)):
                with self.subTest(cell=cell.name, ports=(game_port, http_port)):
                    self._assert_override_wins(cell, game_port, http_port)

    def _assert_missing_directory_refused(self, cell, name, game_port, http_port):
        configured = {
            f"ENGINE_{other}_DIR": "/other/engine"
            for other in ("A", "Q", "B", "L") if other != name
        }
        configured["ENGINE_DIR"] = "/unrelated/content"
        configured["WORLD_ENGINE_DIR"] = ""
        with unittest.mock.patch.dict(os.environ, configured, clear=True):
            with self.assertRaisesRegex(
                live_map.MapError, rf"{cell.name}.*ENGINE_{name}_DIR"
            ):
                self.prerequisite_env(cell, game_port, http_port)

    def test_prerequisites_refuse_missing_selected_engine_directory(self) -> None:
        for cell in self.prerequisite_cells():
            for name, game_port, http_port in (
                ("A", 44594, 1080), ("Q", 44694, 1180),
                ("B", 45594, 2080), ("L", 47594, 3080),
            ):
                with self.subTest(cell=cell.name, engine=name):
                    self._assert_missing_directory_refused(cell, name, game_port, http_port)

    def _assert_unknown_endpoint_refused(self, cell, game_port, http_port):
        with unittest.mock.patch.dict(
            os.environ, {"ENGINE_A_DIR": "/other/engine"}, clear=True
        ):
            with self.assertRaisesRegex(
                live_map.MapError, rf"{game_port}/{http_port}.*WORLD_ENGINE_DIR"
            ):
                self.prerequisite_env(cell, game_port, http_port)

    def test_prerequisites_refuse_unknown_or_mixed_endpoints(self) -> None:
        cell = self.prerequisite_cells()[0]
        for game_port, http_port in ((44594, 1180), (47594, 1080), (50000, 50001)):
            with self.subTest(ports=(game_port, http_port)):
                self._assert_unknown_endpoint_refused(cell, game_port, http_port)

    def test_configured_endpoint_ports_bind_without_a_directory_fallback(self) -> None:
        cell = self.prerequisite_cells()[0]
        with tempfile.TemporaryDirectory() as temp:
            configured = {
                "ENGINE_CUSTOM_DIR": temp,
                "ENGINE_CUSTOM_GAME_PORT": "50000",
                "ENGINE_CUSTOM_HTTP_PORT": "50001",
            }
            with unittest.mock.patch.dict(os.environ, configured, clear=True):
                env, _ = self.prerequisite_env(cell, 50000, 50001)
            self.assertEqual(env["WORLD_ENGINE_DIR"], temp)
            configured.update(
                ENGINE_Q_DIR=temp, ENGINE_Q_GAME_PORT="50000", ENGINE_Q_HTTP_PORT="50001"
            )
            with unittest.mock.patch.dict(os.environ, configured, clear=True):
                with self.assertRaisesRegex(live_map.MapError, "ambiguous.*50000/50001"):
                    self.prerequisite_env(cell, 50000, 50001)

    def _assert_relocated_binding(self, cell, configured, engine_a_settings, temp):
        with unittest.mock.patch.dict(
            os.environ, {**configured, **engine_a_settings}, clear=True
        ):
            env, _ = self.prerequisite_env(cell, 44594, 1080)
        self.assertEqual(env["WORLD_ENGINE_DIR"], temp)

    def test_relocated_engine_can_claim_an_unconfigured_standard_endpoint(self) -> None:
        cell = self.prerequisite_cells()[0]
        with tempfile.TemporaryDirectory() as temp:
            engine_a = Path(temp) / "engine-a"
            engine_a.mkdir()
            configured = {
                "ENGINE_L_DIR": temp,
                "ENGINE_L_GAME_PORT": "44594",
                "ENGINE_L_HTTP_PORT": "1080",
            }
            for engine_a_settings in (
                {},
                {"ENGINE_A_DIR": ""},
                {
                    "ENGINE_A_DIR": str(engine_a),
                    "ENGINE_A_GAME_PORT": "50000",
                    "ENGINE_A_HTTP_PORT": "50001",
                },
            ):
                with self.subTest(engine_a=engine_a_settings):
                    self._assert_relocated_binding(cell, configured, engine_a_settings, temp)
            configured["ENGINE_A_DIR"] = str(engine_a)
            with unittest.mock.patch.dict(os.environ, configured, clear=True):
                with self.assertRaisesRegex(
                    live_map.MapError, "ambiguous.*ENGINE_A_DIR.*ENGINE_L_DIR.*44594/1080"
                ):
                    self.prerequisite_env(cell, 44594, 1080)

    def test_prerequisites_refuse_a_missing_configured_directory(self) -> None:
        cell = self.prerequisite_cells()[0]
        with tempfile.TemporaryDirectory() as temp:
            missing = str(Path(temp) / "missing")
            with unittest.mock.patch.dict(
                os.environ, {"ENGINE_L_DIR": missing}, clear=True
            ):
                with self.assertRaisesRegex(live_map.MapError, "ENGINE_L_DIR.*existing directory"):
                    self.prerequisite_env(cell, 47594, 3080)

    def test_quest_prerequisites_bind_their_pinned_endpoint(self) -> None:
        cell = run_cells.resolve_cells(live_map.load_map(), ["host.quester-v2-cook-bare-engine-q"])[0]
        with tempfile.TemporaryDirectory() as temp:
            with unittest.mock.patch.dict(
                os.environ, {"ENGINE_Q_DIR": temp}, clear=True
            ):
                env, _ = self.prerequisite_env(cell, 47594, 3080)
            self.assertEqual(env["ENGINE_Q_DIR"], temp)
            self.assertEqual((env["WORLD_GAME_PORT"], env["WORLD_HTTP_PORT"]), ("44694", "1180"))

    def test_dry_run_prints_all_prerequisite_bindings_without_running(self) -> None:
        cells = self.prerequisite_cells()
        with tempfile.TemporaryDirectory() as temp:
            evidence = Path(temp) / "not-created"
            with (
                unittest.mock.patch.dict(os.environ, {"ENGINE_A_DIR": temp}, clear=True),
                unittest.mock.patch("sys.stdout", new_callable=io.StringIO) as stream,
                unittest.mock.patch(f"{run_cells.__name__}.run_all", side_effect=AssertionError("live run")),
                unittest.mock.patch(f"{run_cells.__name__}.ensure_clean", side_effect=AssertionError("git check")),
            ):
                result = run_cells.main([
                    "--repo", str(run_cells.RUNNER_DIR.parents[1]),
                    "--cells", ",".join(cell.name for cell in cells),
                    "--prefix", "abc", "--evidence", str(evidence),
                    "--catalog-root", temp, "--dry-run",
                ])
            self.assertEqual(result, 0)
            records = [json.loads(line) for line in stream.getvalue().splitlines()]
            self.assertEqual([record["cell"] for record in records], [cell.name for cell in cells])
            self.assertTrue(all(record["env"]["WORLD_ENGINE_DIR"] == temp for record in records))
            self.assertFalse(evidence.exists())