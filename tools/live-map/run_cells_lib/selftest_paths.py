"""Path, catalog-root, partner-prefix, and unpack-source requirement tests."""
from __future__ import annotations

import os
import tempfile
import unittest
import unittest.mock
from pathlib import Path

import live_map
import run_cells


class PathRequirementTests(unittest.TestCase):
    def test_tick_override_in_command_is_refused(self) -> None:
        with self.assertRaises(live_map.MapError) as context:
            run_cells.build_cell_env(
                run_cells.CellEnvRequest(
                    cell_name="host.quester-v2-cook-bare-engine-q",
                    cell_command=(
                        "LIVE=1 QUESTER_TICK_MS=300 WORLD_GAME_PORT=44694 "
                        "WORLD_HTTP_PORT=1180 ${ISOHOME:?} cargo test"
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
        self.assertIn("QUESTER_TICK_MS", str(context.exception))
        self.assertIn("host.quester-v2-cook-bare-engine-q", str(context.exception))

    def test_ensure_no_tick_override_rejects_a_list(self) -> None:
        bad = [live_map.Cell("quest", "LIVE=1 QUESTER_TICK_MS=300 cargo test", "")]
        with self.assertRaises(live_map.MapError):
            run_cells.ensure_no_tick_override(bad)
        good = [live_map.Cell("quest", "LIVE=1 cargo test", "")]
        run_cells.ensure_no_tick_override(good)

    def test_map_sets_no_tick_override(self) -> None:
        text = (run_cells.RUNNER_DIR / "map.toml").read_text(encoding="utf-8")
        self.assertNotIn("QUESTER_TICK_MS=", text)

    def test_catalog_root_is_required_for_catalog_cells(self) -> None:
        cells = [live_map.Cell("nav.route-search-live", "LIVE=1 RS2B0T=${CATALOG_ROOT:?} cargo test", "")]
        self.assertTrue(run_cells.needs_catalog_root(cells))
        with unittest.mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(live_map.MapError) as context:
                run_cells.ensure_catalog_root(cells, None)
        self.assertIn("--catalog-root", str(context.exception))
        self.assertIn("nav.route-search-live", str(context.exception))
        clean = [live_map.Cell("plain", "LIVE=1 ${ISOHOME:?} cargo test", "")]
        self.assertFalse(run_cells.needs_catalog_root(clean))
        self.assertIsNone(run_cells.ensure_catalog_root(clean, None))

    def test_catalog_root_missing_dir_is_refused(self) -> None:
        cells = [live_map.Cell("nav.route-search-live", "LIVE=1 ${CATALOG_ROOT:?} cargo test", "")]
        with self.assertRaises(live_map.MapError):
            run_cells.ensure_catalog_root(cells, "/no/such/catalog-root-r2")

    def test_catalog_root_uses_environment_when_flag_is_absent(self) -> None:
        cells = [
            live_map.Cell(
                "nav.route-search-live",
                "LIVE=1 ${CATALOG_ROOT:?} cargo test",
                "",
            )
        ]
        with tempfile.TemporaryDirectory() as temporary:
            with unittest.mock.patch.dict(
                os.environ, {"CATALOG_ROOT": temporary}, clear=True
            ):
                self.assertEqual(run_cells.ensure_catalog_root(cells, None), temporary)

    def test_partner_prefix_is_required_for_two_account_cells(self) -> None:
        pair = [
            live_map.Cell(
                "host.two-account-trade",
                "LIVE=1 BOT_LIVE_PARTNER_NAME_PREFIX=${BOT_LIVE_PARTNER_NAME_PREFIX:?} cargo test",
                "",
            )
        ]
        self.assertTrue(run_cells.needs_partner_prefix(pair))
        with unittest.mock.patch.dict(os.environ):
            os.environ.pop("BOT_LIVE_PARTNER_NAME_PREFIX", None)
            with self.assertRaises(live_map.MapError) as context:
                run_cells.ensure_partner_prefix(pair, None, "abc")
            self.assertIn("--partner-prefix", str(context.exception))
            os.environ["BOT_LIVE_PARTNER_NAME_PREFIX"] = "xyz"
            self.assertEqual(run_cells.ensure_partner_prefix(pair, None, "abc"), "xyz")
        self.assertEqual(run_cells.ensure_partner_prefix(pair, "def", "abc"), "def")
        with self.assertRaises(live_map.MapError):
            run_cells.ensure_partner_prefix(pair, "abc", "abc")
        with self.assertRaises(live_map.MapError):
            run_cells.ensure_partner_prefix(pair, "toolong", "abc")
        single = [live_map.Cell("plain", "LIVE=1 ${ISOHOME:?} cargo test", "")]
        self.assertFalse(run_cells.needs_partner_prefix(single))
        self.assertIsNone(run_cells.ensure_partner_prefix(single, None, "abc"))

    def test_nav_pack_defaults_come_from_the_repo_local_data(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp)
            nav = repo / "target" / "local-data" / "nav"
            (nav / "289").mkdir(parents=True)
            (nav / "289" / "274bot.navpack").write_bytes(b"p")
            (nav / "289" / "274bot.navflags").write_bytes(b"f")
            with unittest.mock.patch.dict(os.environ):
                for name in ("NAV_PACK_289", "NAV_FLAGS_289", "NAV_PACK_274"):
                    os.environ.pop(name, None)
                defaults = run_cells.host_defaults(repo)
            self.assertEqual(defaults["NAV_PACK_289"], str(nav / "289" / "274bot.navpack"))
            self.assertEqual(defaults["NAV_FLAGS_289"], str(nav / "289" / "274bot.navflags"))
            self.assertNotIn("NAV_PACK_274", defaults)

    def test_host_path_defaults_use_only_configured_paths(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp)
            isohome = repo / "isohome"
            isohome.write_text("", encoding="utf-8")
            engine_a = repo / "engine-a"
            engine_a.mkdir()
            engine_q = repo / "engine-q"
            engine_q.mkdir()
            snapshot = repo / "snapshot"
            snapshot.mkdir()
            with unittest.mock.patch.dict(os.environ, {}, clear=True):
                defaults = run_cells.host_defaults(repo)
            for key in (
                "ISOHOME",
                "ENGINE_A_DIR",
                "ENGINE_Q_DIR",
                "ENGINE_B_DIR",
                "NAV_SNAPSHOT_ROOT_289",
            ):
                self.assertNotIn(key, defaults)

            configured = {
                "ISOHOME": str(isohome),
                "ENGINE_A_DIR": str(engine_a),
                "ENGINE_Q_DIR": str(engine_q),
                "NAV_SNAPSHOT_ROOT_289": str(snapshot),
            }
            with unittest.mock.patch.dict(os.environ, configured, clear=True):
                defaults = run_cells.host_defaults(repo)
            self.assertEqual(defaults["ISOHOME"], str(isohome))
            self.assertEqual(defaults["ENGINE_A_DIR"], str(engine_a))
            self.assertEqual(defaults["ENGINE_Q_DIR"], str(engine_q))
            self.assertEqual(defaults["ENGINE_B_DIR"], str(engine_a))
            self.assertEqual(defaults["NAV_SNAPSHOT_ROOT_289"], str(snapshot))

    def test_selected_live_cells_require_isohome_before_running(self) -> None:
        cells = [live_map.Cell("live", "LIVE=1 ${ISOHOME:?} cargo test", "")]
        with unittest.mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaisesRegex(live_map.MapError, "ISOHOME.*lab.env"):
                run_cells.require_isohome(cells)

    def test_selected_cells_require_configured_engine_paths(self) -> None:
        cells = [
            live_map.Cell("engine", "LIVE=1 WORLD_ENGINE_DIR=${ENGINE_Q_DIR:?} cargo test", "")
        ]
        with unittest.mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaisesRegex(live_map.MapError, "ENGINE_Q_DIR.*lab.env"):
                run_cells.require_configured_paths(cells)

    def test_unpack_source_is_required_for_panel_cells(self) -> None:
        cells = [live_map.Cell("panel.state-gap-stop-live", "LIVE=1 ISOHOME_DIR=${PANEL_LIVE_HOME:?} cargo test", "")]
        self.assertTrue(run_cells.needs_panel_cache(cells))
        with unittest.mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(live_map.MapError) as context:
                run_cells.ensure_unpack_source(cells, None)
        self.assertIn("--unpack-source", str(context.exception))
        self.assertIn("panel.state-gap-stop-live", str(context.exception))
        clean = [live_map.Cell("plain", "LIVE=1 ${ISOHOME:?} cargo test", "")]
        self.assertFalse(run_cells.needs_panel_cache(clean))
        self.assertIsNone(run_cells.ensure_unpack_source(clean, None))

    def test_unpack_source_missing_dir_is_refused(self) -> None:
        cells = [live_map.Cell("panel.state-gap-stop-live", "ISOHOME_DIR=${PANEL_LIVE_HOME:?} cargo test", "")]
        with self.assertRaises(live_map.MapError):
            run_cells.ensure_unpack_source(cells, "/no/such/unpack-source-r2")

    def test_unpack_source_uses_nav_snapshot_environment(self) -> None:
        cells = [
            live_map.Cell(
                "panel.state-gap-stop-live",
                "LIVE=1 ISOHOME_DIR=${PANEL_LIVE_HOME:?} cargo test",
                "",
            )
        ]
        with tempfile.TemporaryDirectory() as temporary:
            with unittest.mock.patch.dict(
                os.environ, {"NAV_SNAPSHOT_ROOT_289": temporary}, clear=True
            ):
                self.assertEqual(run_cells.ensure_unpack_source(cells, None), temporary)

    def test_stage_copies_files_without_symlink(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / "unpack-289"
            source.mkdir()
            (source / "config").write_text("config-bytes", encoding="utf-8")
            nested = source / "media"
            nested.mkdir()
            (nested / "sprite").write_text("sprite-bytes", encoding="utf-8")
            panel = Path(temp) / "panel-home"
            panel.mkdir()
            record = run_cells.stage_panel_unpack(panel, str(source))
            self.assertIn(str(source), record)
            dest = panel / ".274bot" / "unpack-289"
            self.assertTrue((dest / "config").is_file())
            self.assertTrue((dest / "media" / "sprite").is_file())
            self.assertFalse((dest / "config").is_symlink())
            self.assertFalse(dest.is_symlink())
            again = run_cells.stage_panel_unpack(panel, str(source))
            self.assertEqual(record, again)