"""Per-cell environment construction tests."""
from __future__ import annotations

import os
import tempfile
import unittest
import unittest.mock

import run_cells


class CellEnvTests(unittest.TestCase):
    def test_env_sets_common_values_and_unsets_tick(self) -> None:
        with unittest.mock.patch.dict(
            os.environ,
            {
                "QUESTER_TICK_MS": "300",
                "QUESTER_SPEED_RESTORE": "1",
                "BOT_LIVE_PARTNER_NAME_PREFIX": "def",
                "NIGHTLY_QUIET_LOCK": "/tmp/MAC-QUIET.lock",
            },
        ):
            env, _ = run_cells.build_cell_env(
                run_cells.CellEnvRequest(
                    cell_name="host.sherlock-search-live",
                    cell_command="LIVE=1 WORLD_GAME_PORT=44594 ${ISOHOME:?} cargo test",
                    prefix="abc",
                    live_evidence_dir="/e/cell/pass1/evidence",
                    bot_cache_dir="/e/cell/cache-289",
                    client_unpack_dir="/e/cell/client-unpack",
                    bot_unpack_dir="/e/cell/client-unpack",
                    panel_home="/e/cell/pass1/panel-home",
                    repo="/tmp/repo",
                    engine_game_port=47594,
                    engine_http_port=3080,
                    quest_game_port=47694,
                    quest_http_port=3180,
                    defaults={"ISOHOME": "/isohome"},
                )
            )
        self.assertEqual(env["BOT_LIVE_NAME_PREFIX"], "abc")
        self.assertEqual(env["BOT_LIVE_PARTNER_NAME_PREFIX"], "def")
        self.assertEqual(env["BOT_NAV_BUILD"], "skip")
        self.assertEqual(env["WORLD_GAME_PORT"], "47594")
        self.assertEqual(env["WORLD_HTTP_PORT"], "3080")
        self.assertNotIn("QUESTER_TICK_MS", env)
        self.assertNotIn("QUESTER_SPEED_RESTORE", env)
        self.assertEqual(env["NIGHTLY_QUIET_LOCK"], "/tmp/MAC-QUIET.lock")

    def test_engine_q_marker_uses_quest_ports_without_cell_id(self) -> None:
        env, command = run_cells.build_cell_env(
            run_cells.CellEnvRequest(
                cell_name="host.not-a-quester-name",
                cell_command="LIVE=1 ENGINE_Q_DIR=${ENGINE_Q_DIR:?} ${ISOHOME:?} cargo test",
                prefix="abc",
                live_evidence_dir="/e/cell/pass1/evidence",
                bot_cache_dir="/e/cell/cache-289",
                client_unpack_dir="/e/cell/client-unpack",
                bot_unpack_dir="/e/cell/client-unpack",
                panel_home="/e/cell/pass1/panel-home",
                repo="/tmp/repo",
                engine_game_port=47594,
                engine_http_port=3080,
                quest_game_port=47694,
                quest_http_port=3180,
                defaults={},
            )
        )
        self.assertEqual(env["WORLD_GAME_PORT"], "47694")
        self.assertEqual(env["WORLD_HTTP_PORT"], "3180")
        self.assertEqual(env["QUESTER_SPEED_RESTORE"], "0")
        self.assertNotIn("QUESTER_TICK_MS", env)
        self.assertNotIn("44594", command)
        self.assertNotIn("44694", command)

    def test_prereq_engine_q_ports_override_runner_ports(self) -> None:
        env, command = run_cells.build_cell_env(
            run_cells.CellEnvRequest(
                cell_name="host.prereq-phoenix-kitchen",
                cell_command=(
                    "LIVE=1 WORLD_GAME_PORT=44694 WORLD_HTTP_PORT=1180 "
                    "${ISOHOME:?} cargo test -- --port 44694 --http-port 1180"
                ),
                prefix="abc",
                live_evidence_dir="/e/cell/pass1/evidence",
                bot_cache_dir="/e/cell/cache-289",
                client_unpack_dir="/e/cell/client-unpack",
                bot_unpack_dir="/e/cell/client-unpack",
                panel_home="/e/cell/pass1/panel-home",
                repo="/tmp/repo",
                engine_game_port=47594,
                engine_http_port=3080,
                quest_game_port=47694,
                quest_http_port=3180,
                defaults={},
            )
        )
        self.assertEqual(env["WORLD_GAME_PORT"], "44694")
        self.assertEqual(env["WORLD_HTTP_PORT"], "1180")
        self.assertIn("WORLD_GAME_PORT=44694", command)
        self.assertIn("WORLD_HTTP_PORT=1180", command)
        self.assertIn("--port 44694", command)
        self.assertIn("--http-port 1180", command)
        self.assertNotIn("47594", command)
        self.assertNotIn("3080", command)
        self.assertNotIn("47694", command)
        self.assertNotIn("3180", command)

    def test_quester_in_cell_name_does_not_select_engine_q(self) -> None:
        env, _ = run_cells.build_cell_env(
            run_cells.CellEnvRequest(
                cell_name="host.quester-name-engine-a",
                cell_command="LIVE=1 ${ISOHOME:?} cargo test",
                prefix="abc",
                live_evidence_dir="/e/cell/pass1/evidence",
                bot_cache_dir="/e/cell/cache-289",
                client_unpack_dir="/e/cell/client-unpack",
                bot_unpack_dir="/e/cell/client-unpack",
                panel_home="/e/cell/pass1/panel-home",
                repo="/tmp/repo",
                engine_game_port=47594,
                engine_http_port=3080,
                quest_game_port=47694,
                quest_http_port=3180,
                defaults={},
            )
        )
        self.assertEqual(env["WORLD_GAME_PORT"], "47594")
        self.assertEqual(env["WORLD_HTTP_PORT"], "3080")
        self.assertNotIn("QUESTER_SPEED_RESTORE", env)

    def test_partner_prefix_flag_reaches_cell_env(self) -> None:
        args = run_cells.parse_run_args(
            ["--repo", "/r", "--cells", "a", "--prefix", "abc", "--evidence", "/e",
             "--partner-prefix", "def"]
        )
        self.assertEqual(args.partner_prefix, "def")
        env, _ = run_cells.build_cell_env(
            run_cells.CellEnvRequest(
                cell_name="host.quester-partner-trade",
                cell_command="LIVE=1 ${ISOHOME:?} cargo test",
                prefix="abc",
                live_evidence_dir="/e/cell/pass1/evidence",
                bot_cache_dir="/e/cell/cache-289",
                client_unpack_dir="/e/cell/client-unpack",
                bot_unpack_dir="/e/cell/client-unpack",
                panel_home="/e/cell/pass1/panel-home",
                repo="/tmp/repo",
                engine_game_port=47594,
                engine_http_port=3080,
                quest_game_port=47694,
                quest_http_port=3180,
                partner_prefix="def",
            )
        )
        self.assertEqual(env["BOT_LIVE_PARTNER_NAME_PREFIX"], "def")

    def test_catalog_root_reaches_cell_env(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            env, _ = run_cells.build_cell_env(
                run_cells.CellEnvRequest(
                    cell_name="nav.route-search-live",
                    cell_command="LIVE=1 RS2B0T=${CATALOG_ROOT:?} ${ISOHOME:?} cargo test",
                    prefix="abc",
                    live_evidence_dir="/e/cell/pass1/evidence",
                    bot_cache_dir="/e/cell/cache-289",
                    client_unpack_dir="/e/cell/client-unpack",
                    bot_unpack_dir="/e/cell/client-unpack",
                    panel_home="/e/cell/pass1/panel-home",
                    repo="/tmp/repo",
                    engine_game_port=47594,
                    engine_http_port=3080,
                    quest_game_port=47694,
                    quest_http_port=3180,
                    defaults={},
                    catalog_root=temp,
                )
            )
            self.assertEqual(env["CATALOG_ROOT"], temp)

    def test_isohome_dir_stays_under_evidence(self) -> None:
        env, _ = run_cells.build_cell_env(
            run_cells.CellEnvRequest(
                cell_name="host.script-runtime-load",
                cell_command="LIVE=1 ${ISOHOME:?} cargo test",
                prefix="abc",
                live_evidence_dir="/e/cell/pass1/evidence",
                bot_cache_dir="/e/cell/cache-289",
                client_unpack_dir="/e/cell/client-unpack",
                bot_unpack_dir="/e/cell/client-unpack",
                panel_home="/e/cell/pass1/panel-home",
                repo="/tmp/repo",
                engine_game_port=47594,
                engine_http_port=3080,
                quest_game_port=47694,
                quest_http_port=3180,
                defaults={},
            )
        )
        self.assertEqual(env["ISOHOME_DIR"], "/e/cell/pass1/evidence/home")