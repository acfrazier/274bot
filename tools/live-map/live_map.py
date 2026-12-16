#!/usr/bin/env python3
"""Discover, plan, validate, and run live E2E cells listed in map.toml."""
from __future__ import annotations

import importlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import asdict
from io import StringIO
from pathlib import Path
from unittest.mock import patch

from live_map_lib import cli as _cli
from live_map_lib import selftest_fixtures as _fixtures


def _git(repo: Path, *args: str) -> None:
    subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, text=True)


class LiveMapTests(unittest.TestCase):
    def setUp(self) -> None:
        self.config = validate_map(
            {
                "live": {"globs": ["crates/nav/src/**"]},
                "not_live": {"globs": ["**/*_tests.rs", "docs/**", "tools/**"]},
                "cover": [
                    {"globs": ["crates/nav/src/router.rs"], "cells": ["nav.routes|LIVE=1 cargo test --locked -p nav --lib router::tests:: -- --ignored"]},
                ],
            }
        )


    def upstream_manifest(self) -> UpstreamManifest:
        shared = ("crates/script-js/src/runtime/**",)
        gather_paths = ("crates/script-js/src/compat/gather/**", *shared)
        return UpstreamManifest(
            pin="a" * 40,
            abi_pin="d" * 40,
            cases=(
                UpstreamCase(
                    id="gather-one",
                    path="e2e/gather-one-live.ts",
                    family="gather",
                    capabilities=("inventory",),
                    deadline_seconds=60,
                    gate_class="gating",
                    eligibility="adopted",
                    reason="",
                    family_paths=gather_paths,
                ),
                UpstreamCase(
                    id="gather-two",
                    path="e2e/gather-two-live.ts",
                    family="gather",
                    capabilities=("inventory",),
                    deadline_seconds=60,
                    gate_class="non-gating",
                    eligibility="adopted",
                    reason="",
                    family_paths=gather_paths,
                ),
                UpstreamCase(
                    id="combat-one",
                    path="e2e/combat-one-live.ts",
                    family="combat",
                    capabilities=("combat",),
                    deadline_seconds=90,
                    gate_class="gating",
                    eligibility="adopted",
                    reason="",
                    family_paths=("crates/script-js/src/compat/combat/**", *shared),
                ),
                UpstreamCase(
                    id="gather-excluded",
                    path="e2e/gather-excluded-live.ts",
                    family="gather",
                    capabilities=("two-accounts",),
                    deadline_seconds=60,
                    gate_class="non-gating",
                    eligibility="excluded",
                    reason="requires two accounts",
                    family_paths=gather_paths,
                ),
            ),
        )

    def test_excluded_upstream_case_cannot_be_a_gate(self) -> None:
        raw = json.loads(json.dumps(asdict(self.upstream_manifest())))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "cases.json"
            path.write_text(json.dumps(raw), encoding="utf-8")
            load_upstream_manifest(path)
            raw["cases"][-1]["gate_class"] = "gating"
            path.write_text(json.dumps(raw), encoding="utf-8")
            with self.assertRaisesRegex(MapError, "excluded cases must be non-gating"):
                load_upstream_manifest(path)

    def test_upstream_family_change_selects_adopted_family_as_one_group(self) -> None:
        config = validate_map(
            {
                "live": {"globs": ["crates/script-js/src/compat/gather/**"]},
                "not_live": {"globs": ["tools/**"]},
                "cover": [
                    {
                        "globs": ["tools/live-map/upstream-cases.json"],
                        "cells": [
                            "host.upstream-e2e-adopted|LIVE=1 ${ISOHOME:?} cargo test --locked -p host-play --features test-support,js --test upstream_e2e upstream_e2e_corpus -- --ignored --nocapture|--locked -p host-play --features test-support,js --test upstream_e2e upstream_e2e_corpus -- --ignored --nocapture"
                        ],
                    }
                ],
            }
        )
        plan = make_plan(
            ["crates/script-js/src/compat/gather/worker.rs"], config, self.upstream_manifest()
        )
        self.assertEqual(
            [case.id for case in plan.upstream_cases],
            ["gather-one", "gather-two"],
        )
        self.assertEqual(
            [cell.name for cell in plan.cells],
            ["host.upstream-e2e-adopted"],
        )
        self.assertEqual(plan.upstream_runner, plan.cells[0])

    def test_upstream_shared_paths_and_metadata_changes_select_full_adopted_set(self) -> None:
        manifest = self.upstream_manifest()
        adopted_ids = ["gather-one", "gather-two", "combat-one"]
        for path in (
            "crates/script-js/src/runtime/bindings.rs",
            "crates/script-js/src/materialize/skills_v8.rs",
            "crates/script-js/src/library/prepare.rs",
            "crates/script-js/schema/isolate.fbs",
            UPSTREAM_CASES_RELATIVE_PATH,
        ):
            with self.subTest(path=path):
                self.assertEqual(
                    [case.id for case in select_upstream_cases([path], manifest)],
                    adopted_ids,
                )

    def test_upstream_exact_case_and_native_or_ui_changes_stay_narrow(self) -> None:
        manifest = self.upstream_manifest()
        self.assertEqual(
            [case.id for case in select_upstream_cases(["e2e/gather-one-live.ts"], manifest)],
            ["gather-one"],
        )
        self.assertEqual(select_upstream_cases(["crates/nav/src/router.rs"], manifest), ())
        native_plan = make_plan(
            ["crates/nav/src/router.rs"], self.config, manifest
        )
        self.assertEqual([cell.name for cell in native_plan.cells], ["nav.routes"])
        self.assertEqual(native_plan.upstream_cases, ())
        ui_plan = make_plan(["crates/panel/src/views.rs"], self.config, manifest)
        self.assertEqual(ui_plan.upstream_cases, ())
        self.assertIsNone(ui_plan.upstream_runner)

    def test_glob_matches_components_and_double_star(self) -> None:
        self.assertTrue(matches("crates/nav/src/router.rs", "crates/nav/src/**"))
        self.assertTrue(matches("crates/nav/src/router/heap.rs", "crates/nav/src/router/**"))
        self.assertFalse(matches("crates/nav/tests/router.rs", "crates/nav/src/**"))
        self.assertFalse(matches("../outside.rs", "**"))

    def test_not_live_overrides_live_and_cells_deduplicate(self) -> None:
        plan = make_plan(
            [
                "crates/nav/src/router.rs",
                "crates/nav/src/router_tests.rs",
                "tools/check.py",
            ],
            self.config,
        )
        self.assertEqual([cell.name for cell in plan.cells], ["nav.routes"])
        self.assertEqual(plan.uncovered, ())
        self.assertEqual(plan.unclassified, ())
        self.assertEqual(plan.not_live, ("crates/nav/src/router_tests.rs", "tools/check.py"))

    def test_exact_test_source_cover_overrides_not_live_glob(self) -> None:
        path = "crates/host-play/tests/revision_377_live/menu.rs"
        config = validate_map(
            {
                "live": {"globs": ["src/**"]},
                "not_live": {"globs": ["**/tests/**"]},
                "cover": [
                    {
                        "globs": [path],
                        "cells": [
                            "host.menu-377-trade-duel-loc-live|LIVE=1 cargo test --locked -p host-play --test revision_377_live -- --ignored --exact menu::trade_duel_loc_menu_377"
                        ],
                    }
                ],
            }
        )
        plan = make_plan([path], config)
        self.assertEqual(
            [cell.name for cell in plan.cells],
            ["host.menu-377-trade-duel-loc-live"],
        )
        self.assertEqual(plan.not_live, ())
        self.assertEqual(plan.uncovered, ())
        self.assertEqual(plan.unclassified, ())

    def test_wildcard_covers_and_non_test_exact_covers_stay_not_live(self) -> None:
        config = load_map()
        for path in (
            "crates/script/src/quester/inventory_tests.rs",
            "Cargo.lock",
        ):
            with self.subTest(path=path):
                plan = make_plan([path], config)
                self.assertEqual(plan.cells, ())
                self.assertEqual(plan.uncovered, ())
                self.assertEqual(plan.unclassified, ())
                self.assertEqual(plan.not_live, (path,))

    def test_diff_of_live_test_sources_selects_their_cells(self) -> None:
        config = load_map()
        with tempfile.TemporaryDirectory(prefix="live-map-test-sources-") as temp:
            repo = Path(temp)
            _git(repo, "init", "--quiet")
            _git(repo, "config", "user.name", "Live Map Test")
            _git(repo, "config", "user.email", "live-map-test@example.invalid")
            (repo / "README.md").write_text("base\n", encoding="utf-8")
            _git(repo, "add", "README.md")
            _git(repo, "commit", "--quiet", "-m", "base")
            _git(repo, "branch", "baseline")
            changed = [
                "crates/host-play/tests/revision_377_live/menu.rs",
                "crates/host-play/tests/quester_path_live.rs",
                "crates/host-play/tests/revision_377_live/cook.rs",
                "crates/host-play/tests/revision_377_live/quantity.rs",
                "crates/host-play/tests/revision_377_live/varbit.rs",
            ]
            for relative in changed:
                target = repo / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text("changed\n", encoding="utf-8")
            _git(repo, "add", *changed)
            _git(repo, "commit", "--quiet", "-m", "change test sources")
            paths = diff_paths("baseline..HEAD", repo)
            plan = make_plan(paths, config)
        selected = {cell.name for cell in plan.cells}
        self.assertIn("host.menu-377-trade-duel-loc-live", selected)
        self.assertIn("host.quester-path-engine-q", selected)
        self.assertIn("host.receipt-377-cook-raster-live", selected)
        self.assertIn("host.quantity-377-make-x-live", selected)
        self.assertIn("host.varbit-377-known-missing-live", selected)
        self.assertEqual(plan.not_live, ())
        self.assertEqual(plan.uncovered, ())
        self.assertEqual(plan.unclassified, ())
    def test_commands_deduplicate_by_command(self) -> None:
        config = validate_map(
            {
                "live": {"globs": ["src/**"]},
                "not_live": {"globs": ["docs/**"]},
                "cover": [
                    {"globs": ["src/a.rs"], "cells": ["nav.z-route|LIVE=1 cargo test --locked -p nav --lib router::tests:: -- --ignored"]},
                    {"globs": ["src/b.rs"], "cells": ["nav.a-route|LIVE=1 cargo test --locked -p nav --lib router::tests:: -- --ignored"]},
                ],
            }
        )
        plan = make_plan(["src/a.rs", "src/b.rs"], config)
        self.assertEqual([cell.name for cell in plan.cells], ["nav.a-route"])

    def test_duplicate_commands_need_the_same_selector(self) -> None:
        raw = {
            "live": {"globs": ["src/**"]},
            "not_live": {"globs": ["docs/**"]},
            "cover": [
                {"globs": ["src/a.rs"], "cells": ["nav.a|LIVE=1 panel-harness --live nav_a|--locked -p nav --lib router::tests::route"]},
                {"globs": ["src/b.rs"], "cells": ["nav.b|LIVE=1 panel-harness --live nav_a|--locked -p nav --lib router::tests::search"]},
            ],
        }
        with self.assertRaises(MapError):
            validate_map(raw)

    def test_selector_is_derived_from_the_cell_test_command(self) -> None:
        selector = _test_selector_from_command(
            "ISOHOME nice -n 10 cargo test --locked -p host-play "
            "--features live-harness,memory-profile --lib "
            "-- --ignored --exact api_gather_live_tests::live_receipt --nocapture --test-threads=1"
        )
        self.assertEqual(
            selector,
            "--locked -p host-play --features live-harness,memory-profile --lib "
            "-- --ignored --exact api_gather_live_tests::live_receipt",
        )

    def test_non_test_cell_command_requires_a_selector(self) -> None:
        raw = {
            "live": {"globs": ["src/**"]},
            "not_live": {"globs": ["docs/**"]},
            "cover": [{"globs": ["src/**"], "cells": ["panel.nav|LIVE=1 panel-harness --live nav_full"]}],
        }
        with self.assertRaises(MapError):
            validate_map(raw)

    def test_uncovered_and_unclassified_paths_are_findings(self) -> None:
        plan = make_plan(["crates/nav/src/new_area.rs", "mystery/file.rs"], self.config)
        self.assertEqual(plan.uncovered, ("crates/nav/src/new_area.rs",))
        self.assertEqual(plan.unclassified, ("mystery/file.rs",))

    def test_conflicting_cell_commands_are_rejected(self) -> None:
        raw = {
            "live": {"globs": ["src/**"]},
            "not_live": {"globs": ["docs/**"]},
            "cover": [
                {"globs": ["src/**"], "cells": ["one|LIVE=1 cargo test --locked -p nav --lib router::tests::route -- --ignored"]},
                {"globs": ["src/**"], "cells": ["one|LIVE=1 cargo test --locked -p nav --lib router::tests::other -- --ignored"]},
            ],
        }
        with self.assertRaises(MapError):
            validate_map(raw)

    def test_verify_cells_requires_configured_isohome(self) -> None:
        output = StringIO()
        with patch.dict(os.environ, {}, clear=True), redirect_stderr(output):
            self.assertEqual(verify_cells(self.config), 2)
        self.assertIn("ISOHOME", output.getvalue())
        self.assertIn("lab.env", output.getvalue())

    def test_verify_cells_rejects_an_empty_test_list(self) -> None:
        config = validate_map(
            {
                "live": {"globs": ["src/**"]},
                "not_live": {"globs": ["docs/**"]},
                "cover": [
                    {"globs": ["src/**"], "cells": ["nav.routes|LIVE=1 cargo test --locked -p nav --lib router::tests:: -- --ignored"]}
                ],
            }
        )
        result = subprocess.CompletedProcess(
            args=[],
            returncode=0,
            stdout="0 tests, 0 benchmarks\n",
            stderr="",
        )
        output = StringIO()
        with patch.dict(os.environ, {"ISOHOME": sys.executable}), patch(
            "subprocess.run", return_value=result
        ), redirect_stdout(output):
            self.assertEqual(verify_cells(config), 1)
        self.assertIn("selected tests: 0", output.getvalue())

    def test_diff_reads_a_temporary_git_repository(self) -> None:
        with tempfile.TemporaryDirectory(prefix="live-map-self-test-") as temp:
            repo = Path(temp)
            _git(repo, "init", "--quiet")
            _git(repo, "config", "user.name", "Live Map Test")
            _git(repo, "config", "user.email", "live-map-test@example.invalid")
            (repo / "README.md").write_text("base\n", encoding="utf-8")
            _git(repo, "add", "README.md")
            _git(repo, "commit", "--quiet", "-m", "base")
            _git(repo, "branch", "baseline")
            for relative in (
                "crates/nav/src/router.rs",
                "crates/nav/src/router_tests.rs",
                "tools/check.py",
                "mystery/file.rs",
            ):
                target = repo / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text("changed\n", encoding="utf-8")
            _git(repo, "add", "crates/nav/src/router.rs", "crates/nav/src/router_tests.rs", "tools/check.py", "mystery/file.rs")
            _git(repo, "commit", "--quiet", "-m", "change")
            paths = diff_paths("baseline..HEAD", repo)
            plan = make_plan(paths, self.config)
            self.assertEqual([cell.name for cell in plan.cells], ["nav.routes"])
            self.assertEqual(plan.uncovered, ())
            self.assertEqual(plan.unclassified, ("mystery/file.rs",))

    def test_shared_protocol_paths_select_no_377_cells(self) -> None:
        config = load_map()
        for path in (
            "vendor/fr-client-rust/crates/client/src/client/client.rs",
            "vendor/fr-client-rust/crates/client/src/io/client_stream.rs",
            "vendor/fr-client-rust/crates/client/src/io/packet.rs",
        ):
            with self.subTest(path=path):
                plan = make_plan([path], config)
                self.assertEqual({cell.name for cell in plan.cells if "377" in cell.name}, set())
                self.assertEqual(plan.uncovered, ())
                self.assertEqual(plan.unclassified, ())

    def test_ondemand_path_selects_377_live_receipt(self) -> None:
        config = load_map()
        plan = make_plan(
            ["vendor/fr-client-rust/crates/client/src/io/ondemand.rs"], config
        )
        self.assertEqual(
            {cell.name for cell in plan.cells if "377" in cell.name},
            {"host.receipt-377-client-live"},
        )
        self.assertEqual(plan.uncovered, ())
        self.assertEqual(plan.unclassified, ())

    def test_377_protocol_paths_select_both_live_cells(self) -> None:
        config = load_map()
        required = {"host.receipt-377-client-live", "host.menu-377-hans-live"}
        for path in (
            "vendor/fr-client-rust/crates/client/src/client/outbound_377.rs",
            "vendor/fr-client-rust/crates/client/src/io/client_prot_377.rs",
        ):
            with self.subTest(path=path):
                plan = make_plan([path], config)
                self.assertTrue(required.issubset({cell.name for cell in plan.cells}))
                self.assertEqual(plan.uncovered, ())
                self.assertEqual(plan.unclassified, ())

    def test_every_map_cell_is_a_real_live_run(self) -> None:
        for index, row in enumerate(load_map()["cover"]):
            for cell_spec in row["cells"]:
                cell = _cell_fields(cell_spec, f"cover row {index + 1}")
                with self.subTest(cell=cell.name):
                    self.assertIsNone(_not_live_reason(cell))

    def test_non_live_cells_are_refused(self) -> None:
        offline = "ISOHOME nice -n 10 cargo test --locked -p script-js --test compat_v1_bank"
        refused = (
            ("offline cargo test", "compat.bank|" + offline),
            ("LIVE=1 plain test", "compat.bank|LIVE=1 " + offline),
            ("LIVE=1 listing", "compat.bank|LIVE=1 " + offline + " -- --ignored --list"),
            ("GNU unset=", "compat.bank|env --unset=LIVE LIVE=1 " + offline + " -- --ignored"),
            ("GNU unset word", "compat.bank|env --unset LIVE LIVE=1 " + offline + " -- --ignored"),
            ("short unset", "compat.bank|env -uLIVE LIVE=1 " + offline + " -- --ignored"),
            ("headless name", "compat.bank-headless|LIVE=1 " + offline),
            ("LIVE unset", "compat.bank|env -u LIVE " + offline),
            ("python tool", "script.release|python3 -B tools/live-map/release_refusal.py|--locked -p script --lib"),
            ("other binary", "tool.run|cargo run --locked -p seed-calc --bin seed-calc|--locked -p seed-calc --lib"),
            ("binary test only", "panel.test|cargo test --locked -p panel --features live-harness --bin panel-harness"),
            (
                "operator binary given a harness flag",
                "tui.live|LIVE=1 cargo run --locked -p tui --bin tui-play -- --live script_walk|--locked -p tui --lib",
            ),
            (
                "operator binary given an attached harness flag",
                "panel.paints|cargo run --locked -p panel --bin panel-play -- --nav-paints=on|--locked -p panel --lib",
            ),
        )
        for label, spec in refused:
            with self.subTest(label=label):
                raw = {
                    "live": {"globs": ["src/**"]},
                    "not_live": {"globs": ["docs/**"]},
                    "cover": [{"globs": ["src/a.rs"], "cells": [spec]}],
                }
                with self.assertRaisesRegex(MapError, "not a live run"):
                    validate_map(raw)

    def test_live_engine_and_frontend_binary_cells_are_accepted(self) -> None:
        accepted = (
            "nav.door|LIVE=1 ISOHOME nice -n 10 cargo test --locked -p scenario --test nav_door -- --ignored",
            "tui.walk|ISOHOME nice -n 10 cargo run --locked -p tui --features live-harness --bin tui-harness -- --live script_walk|--locked -p tui --lib",
            "panel.smoke|cargo run --locked -p panel --features scenario-luau,live-harness --bin panel-harness -- --smoke|--locked -p panel --lib",
            "tui.recover|ISOHOME nice -n 10 cargo run --locked -p tui --bin tui-play -- state recover|--locked -p tui --lib",
            "nav.include|LIVE=1 cargo test --locked -p scenario --test nav_door -- --include-ignored",
            "panel.recover|cargo run --locked -p panel --bin panel-play -- state recover|--locked -p panel --lib",
        )
        for spec in accepted:
            with self.subTest(spec=spec):
                self.assertIsNone(_not_live_reason(_cell_fields(spec, "fixture")))

    def test_diff_expands_real_submodule_paths_and_requires_missing_commit_fetch(self) -> None:
        evidence = _fixtures.check_test_tmpdir(self)
        with tempfile.TemporaryDirectory(prefix="live-map-submodule-", dir=evidence) as temp:
            root = Path(temp)
            client = root / "client"
            parent = root / "parent"
            _fixtures.init_repo(client)
            _fixtures.init_repo(parent)
            client_file = _fixtures.build_client_baseline(client)
            base = _fixtures.add_submodule(parent, client)
            _fixtures.rewrite_login(client_file)
            login_update = _fixtures.commit_and_sync(
                client, parent, "change login", "update client login",
                ["crates/client/src/client/client.rs"],
            )
            _fixtures.assert_login_plan(self, parent, base, login_update)

            _fixtures.write_client_tests(client)
            test_update = _fixtures.commit_and_sync(
                client, parent, "test-only change", "update client tests",
                ["crates/client/src/client/client_tests.rs"],
            )
            test_commit = _fixtures.head_of(client)
            _fixtures.assert_test_plan(self, parent, login_update, test_update)

            _fixtures.move_client_source(client)
            moved_update = _fixtures.commit_and_sync(
                client, parent, "move client source", "update client rename", ["-A"],
            )
            _fixtures.assert_moved_plan(self, parent, test_update, moved_update)

            missing = "deadbeef" * 5
            missing_base = _fixtures.commit_missing_gitlink(parent, missing)
            missing_head = _fixtures.restore_gitlink(parent, test_commit)
            _fixtures.assert_missing_gitlink_refused(
                self, parent, missing_base, missing_head, missing
            )

    def test_diff_lists_removed_paths_for_renames(self) -> None:
        with tempfile.TemporaryDirectory(prefix="live-map-rename-") as temp:
            repo = Path(temp)
            _git(repo, "init", "--quiet")
            _git(repo, "config", "user.name", "Live Map Test")
            _git(repo, "config", "user.email", "live-map-test@example.invalid")
            old = repo / "crates/nav/src/world_state.rs"
            old.parent.mkdir(parents=True, exist_ok=True)
            old.write_text("base\n", encoding="utf-8")
            _git(repo, "add", "crates/nav/src/world_state.rs")
            _git(repo, "commit", "--quiet", "-m", "base")
            _git(repo, "branch", "baseline")
            new = repo / "crates/nav/src/world_state_tests.rs"
            old.rename(new)
            _git(repo, "add", "-A")
            _git(repo, "commit", "--quiet", "-m", "rename")
            self.assertEqual(
                diff_paths("baseline..HEAD", repo),
                ["crates/nav/src/world_state.rs", "crates/nav/src/world_state_tests.rs"],
            )

    def test_python_310_subset_parser_reads_the_map_shape(self) -> None:
        with tempfile.TemporaryDirectory(prefix="live-map-toml-") as temp:
            path = Path(temp) / "map.toml"
            path.write_text(
                '[live]\nglobs = ["src/**"]\n'
                '[not_live]\nglobs = ["docs/**"]\n'
                '[[cover]]\nglobs = ["src/**"]\n'
                'cells = [\n "one|LIVE=1 cargo test --locked -p nav --lib router::tests:: -- --ignored",\n]\n',
                encoding="utf-8",
            )
            parsed = validate_map(_load_toml_310(path))
            self.assertEqual(
                parsed["cover"][0]["cells"],
                ["one|LIVE=1 cargo test --locked -p nav --lib router::tests:: -- --ignored"],
            )

    def test_cli_list_paths_and_json(self) -> None:
        list_out = StringIO()
        with redirect_stdout(list_out):
            self.assertEqual(main(["--list", "e2e.", "--json"]), 0)
        payload = json.loads(list_out.getvalue())
        self.assertGreaterEqual(payload["count"], 13)
        self.assertEqual(payload["by_prefix"], {"e2e": payload["count"]})

        paths_out = StringIO()
        with redirect_stdout(paths_out):
            code = main([
                "--paths",
                "crates/script/src/clue/talk.rs",
                "crates/script/src/gatherer/runner.rs",
                "crates/script/src/api_combat/report.rs",
                "--json",
            ])
        self.assertEqual(code, 0)
        plan_payload = json.loads(paths_out.getvalue())
        names = {cell["name"] for cell in plan_payload["cells"]}
        self.assertGreaterEqual(len([name for name in names if name.startswith("e2e.")]), 13)
        self.assertEqual(plan_payload["uncovered"], [])
        self.assertEqual(plan_payload["unclassified"], [])


def self_test() -> int:
    with tempfile.TemporaryDirectory(
        prefix=".live-map-self-test-", dir=ROOT
    ) as temp:
        evidence_root = Path(temp) / "evidence"
        test_tmpdir = evidence_root / "live-map-test"
        test_tmpdir.mkdir(parents=True)
        with patch.dict(
            os.environ,
            {
                "LIVE_EVIDENCE_DIR": str(evidence_root),
                "LIVE_MAP_TEST_TMPDIR": str(test_tmpdir),
            },
        ):
            suite = unittest.TestSuite()
            loader = unittest.defaultTestLoader
            suite.addTests(loader.loadTestsFromTestCase(LiveMapTests))
            ux_module = importlib.import_module("live_map_lib.selftest_ux")
            suite.addTests(loader.loadTestsFromTestCase(ux_module.LiveMapUxTests))
            result = unittest.TextTestRunner(verbosity=2).run(suite)
            return 0 if result.wasSuccessful() else 1


def _run_cells_subcommand(raw: list[str]) -> int:
    try:
        run_cells = importlib.import_module("run_cells")
    except ModuleNotFoundError:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        run_cells = importlib.import_module("run_cells")
    return run_cells.main(raw[1:])


def main(argv: list[str] | None = None) -> int:
    raw = list(argv) if argv is not None else sys.argv[1:]
    if raw and raw[0] == "run":
        return _run_cells_subcommand(raw)
    return _cli.dispatch(argv, __doc__, self_test)

_LIB_MODULES = (
    "live_map_lib.cells",
    "live_map_lib.constants",
    "live_map_lib.globs",
    "live_map_lib.gitdiff",
    "live_map_lib.mapfile",
    "live_map_lib.model",
    "live_map_lib.planning",
    "live_map_lib.report",
    "live_map_lib.upstream",
)
for _module_name in _LIB_MODULES:
    _module = importlib.import_module(_module_name)
    for _name in dir(_module):
        if not _name.startswith("__") and _name not in ("annotations", "live_map"):
            globals().setdefault(_name, getattr(_module, _name))


if __name__ == "__main__":
    raise SystemExit(main())

