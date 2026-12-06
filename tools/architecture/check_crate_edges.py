#!/usr/bin/env python3
"""Enforce workspace crate-edge DAG and boundary rules via `cargo metadata`.

Uses only Python 3.11+ stdlib (`tomllib`, `json`, `subprocess`, `unittest`).

    python3 -B tools/architecture/check_crate_edges.py
    python3 -B tools/architecture/check_crate_edges.py --root /path/to/repo
    python3 -B tools/architecture/check_crate_edges.py --self-test
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
import unittest
from pathlib import Path

if sys.version_info < (3, 11):
    sys.stderr.write(
        f"check_crate_edges.py requires Python 3.11+ (found {sys.version.split()[0]})\n"
    )
    raise SystemExit(2)

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check_crate_edges_lib.policy import DEFAULT_POLICY_REL, load_policy
from check_crate_edges_lib.checks import check_tree




class CrateEdgeSelfTests(unittest.TestCase):
    def _fixture(
        self,
        members: list[str],
        edges: list[tuple[str, str, str, bool, list[str], bool, str | None]],
        allows: list[str],
        *,
        root_toml: str = "[workspace]\nmembers = []\n",
        extra_files: dict[str, str] | None = None,
        path_packages: dict[str, str] | None = None,
        features: dict[str, dict[str, list[str]]] | None = None,
    ) -> list[str]:
        with tempfile.TemporaryDirectory(prefix="crate-edges-test-") as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(root_toml, encoding="utf-8")
            for rel, content in (extra_files or {}).items():
                p = root / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(content, encoding="utf-8")
            policy_text = (
                "schema_version = 1\n"
                "[workspace]\n"
                f"members = {json.dumps(members)}\n"
                "[workspace.path_packages]\n"
                + "".join(f"{k} = {json.dumps(v)}\n" for k, v in (path_packages or {}).items())
                + "[root_patches]\n"
                + "\n".join(allows)
                + "\n"
            )
            policy_path = root / "crate-edges.toml"
            policy_path.write_text(policy_text, encoding="utf-8")
            policy = load_policy(policy_path)

            packages = []
            ws_ids = []
            by_name: dict[str, list[dict]] = {m: [] for m in members}
            for src, dst, kind, optional, feats, default_feats, source in edges:
                dep_path = str(root / "crates" / dst) if source is None else None
                by_name[src].append(
                    {
                        "name": dst,
                        "kind": None if kind in ("normal", "optional") else kind,
                        "rename": None,
                        "optional": optional,
                        "features": feats,
                        "uses_default_features": default_feats,
                        "path": dep_path,
                        "source": source,
                    }
                )
            for name in members:
                pid = f"path+file://{root}/crates/{name}#0.1.0"
                ws_ids.append(pid)
                packages.append(
                    {
                        "id": pid,
                        "name": name,
                        "manifest_path": str(root / "crates" / name / "Cargo.toml"),
                        "features": (features or {}).get(name, {}),
                        "dependencies": by_name[name],
                    }
                )
            meta = {"workspace_members": ws_ids, "packages": packages}
            return check_tree(root, policy, metadata=meta)

    def test_valid_dag_passes(self) -> None:
        errors = self._fixture(
            members=["api", "nav-planner", "script", "host-play"],
            edges=[
                ("nav-planner", "api", "normal", False, [], False, None),
                ("script", "api", "normal", False, [], True, None),
                ("host-play", "script", "normal", False, [], True, None),
                ("host-play", "nav-planner", "normal", False, [], True, None),
            ],
            allows=[
                '[[allow]]\nfrom = "nav-planner"\nto = "api"\nkinds = ["normal"]\nno_default_features_for = ["normal"]\nallowed_features = { normal = [] }\nreason = "no default features"',
                '[[allow]]\nfrom = "script"\nto = "api"\nkinds = ["normal"]\nreason = "ok"',
                '[[allow]]\nfrom = "host-play"\nto = "script"\nkinds = ["normal"]\nreason = "ok"',
                '[[allow]]\nfrom = "host-play"\nto = "nav-planner"\nkinds = ["normal"]\nreason = "ok"',
            ],
        )
        self.assertEqual(errors, [])

    def test_disallowed_edge_fails(self) -> None:
        errors = self._fixture(
            members=["script", "nav-executor"],
            edges=[("script", "nav-executor", "normal", False, [], True, None)],
            allows=[],
        )
        self.assertTrue(any("disallowed crate edge: script -> nav-executor (normal)" in e for e in errors), errors)

    def test_required_normal_vs_optional_only_fails(self) -> None:
        errors = self._fixture(
            members=["host-play", "script-js"],
            edges=[("host-play", "script-js", "normal", False, [], True, None)],
            allows=['[[allow]]\nfrom = "host-play"\nto = "script-js"\nkinds = ["optional"]\nreason = "optional only"'],
        )
        self.assertTrue(any("disallowed crate edge kind: host-play -> script-js is normal" in e for e in errors), errors)

    def test_cycle_fails(self) -> None:
        errors = self._fixture(
            members=["a", "b"],
            edges=[
                ("a", "b", "normal", False, [], True, None),
                ("b", "a", "normal", False, [], True, None),
            ],
            allows=[
                '[[allow]]\nfrom = "a"\nto = "b"\nkinds = ["normal"]\nreason = "ok"',
                '[[allow]]\nfrom = "b"\nto = "a"\nkinds = ["normal"]\nreason = "ok"',
            ],
        )
        self.assertTrue(any("non-dev dependency cycle: a -> b -> a" in e for e in errors), errors)

    def test_git_dep_and_unlisted_patch_fail(self) -> None:
        errors = self._fixture(
            members=["api"],
            edges=[("api", "evil", "normal", False, [], True, "git+https://example.com/evil.git")],
            allows=[],
            root_toml='[workspace]\nmembers = []\n[patch.crates-io]\nfoo = { path = "vendor/foo" }\n',
            extra_files={".cargo/config.toml": "[build]\n"},
        )
        self.assertTrue(any("git dependency forbidden" in e for e in errors), errors)
        self.assertTrue(any("unlisted root patch: foo" in e for e in errors), errors)
        self.assertTrue(any("forbidden Cargo config override: .cargo/config.toml" in e for e in errors), errors)

    def test_feature_and_default_feature_guard_fails(self) -> None:
        errors = self._fixture(
            members=["nav-planner", "api"],
            edges=[("nav-planner", "api", "normal", False, ["embedded-game-data"], True, None)],
            allows=[
                '[[allow]]\nfrom = "nav-planner"\nto = "api"\nkinds = ["normal"]\nno_default_features_for = ["normal"]\nallowed_features = { normal = [] }\nreason = "stage1 only"'
            ],
        )
        self.assertTrue(any("default-features must be false" in e for e in errors), errors)
        self.assertTrue(any("disallowed feature(s) on nav-planner -> api (normal): embedded-game-data" in e for e in errors), errors)

    def test_patch_source_and_spec_are_verified_in_full(self) -> None:
        listed = 'foo = "vendor/foo"'
        version_only = self._fixture(
            members=["api"],
            edges=[],
            allows=[listed],
            root_toml='[workspace]\nmembers = []\n[patch.crates-io]\nfoo = { path = "vendor/foo" }\nbar = { version = "1" }\n',
            path_packages={"foo": "vendor/foo"},
            extra_files={"vendor/foo/Cargo.toml": "[package]\nname = \"foo\"\n"},
        )
        self.assertTrue(any("[patch.crates-io].bar must be a table with only `path`" in e for e in version_only), version_only)
        same_key = self._fixture(
            members=["api"],
            edges=[],
            allows=[listed],
            root_toml=(
                '[workspace]\nmembers = []\n[patch.crates-io]\nfoo = { path = "vendor/foo" }\n'
                '[patch."https://example.com/index"]\nfoo = { path = "vendor/foo" }\n'
            ),
            path_packages={"foo": "vendor/foo"},
            extra_files={"vendor/foo/Cargo.toml": "[package]\nname = \"foo\"\n"},
        )
        self.assertTrue(any("[patch.https://example.com/index] is forbidden" in e for e in same_key), same_key)
        shadowed = self._fixture(
            members=["api"],
            edges=[],
            allows=[listed],
            root_toml=(
                '[workspace]\nmembers = []\n[patch."https://example.com/index"]\nfoo = { path = "vendor/evil" }\n'
                '[patch.crates-io]\nfoo = { path = "vendor/foo" }\n'
            ),
            path_packages={"foo": "vendor/foo"},
            extra_files={"vendor/foo/Cargo.toml": "[package]\nname = \"foo\"\n"},
        )
        self.assertTrue(any("[patch.https://example.com/index] is forbidden" in e for e in shadowed), shadowed)
        git_spec = self._fixture(
            members=["api"],
            edges=[],
            allows=[],
            root_toml='[workspace]\nmembers = []\n[patch.crates-io]\nfoo = { path = "vendor/foo", git = "https://example.com/foo" }\n',
        )
        self.assertTrue(any("[patch.crates-io].foo must be a table with only `path`" in e for e in git_spec), git_spec)

    def test_default_feature_cannot_enable_an_optional_only_edge(self) -> None:
        allow = '[[allow]]\nfrom = "host-play"\nto = "scenario"\nkinds = ["optional"]\nreason = "optional only"'
        for default in (["dep:scenario"], ["scenario"], ["live"]):
            features = {"default": default, "scenario": ["dep:scenario"], "live": ["dep:scenario"]}
            errors = self._fixture(
                members=["host-play", "scenario"],
                edges=[("host-play", "scenario", "optional", True, [], True, None)],
                allows=[allow],
                features={"host-play": features},
            )
            self.assertTrue(
                any("default feature of host-play activates optional edge host-play -> scenario" in e for e in errors),
                (default, errors),
            )
        ok = self._fixture(
            members=["host-play", "scenario"],
            edges=[("host-play", "scenario", "optional", True, [], True, None)],
            allows=[allow],
            features={"host-play": {"default": [], "live": ["dep:scenario"]}},
        )
        self.assertEqual(ok, [])
        intended = self._fixture(
            members=["host-play", "scenario"],
            edges=[("host-play", "scenario", "optional", True, [], True, None)],
            allows=[allow.replace('kinds = ["optional"]', 'kinds = ["optional"]\ndefault_activated = true')],
            features={"host-play": {"default": ["dep:scenario"]}},
        )
        self.assertEqual(intended, [])
        stale = self._fixture(
            members=["host-play", "scenario"],
            edges=[("host-play", "scenario", "optional", True, [], True, None)],
            allows=[allow.replace('kinds = ["optional"]', 'kinds = ["optional"]\ndefault_activated = true')],
            features={"host-play": {"default": []}},
        )
        self.assertTrue(any("stale default_activated" in e for e in stale), stale)

    def test_feature_forwarding_cannot_bypass_allowed_features(self) -> None:
        allow = (
            '[[allow]]\nfrom = "a"\nto = "b"\nkinds = ["normal"]\n'
            'no_default_features_for = ["normal"]\nallowed_features = { normal = ["ok"] }\nreason = "guarded"'
        )
        for items in (["b/guarded"], ["b?/guarded"]):
            errors = self._fixture(
                members=["a", "b"],
                edges=[("a", "b", "normal", False, [], False, None)],
                allows=[allow],
                features={"a": {"default": items}},
            )
            self.assertTrue(
                any("disallowed feature(s) forwarded by a features to b (normal): guarded" in e for e in errors),
                (items, errors),
            )
        ok = self._fixture(
            members=["a", "b"],
            edges=[("a", "b", "normal", False, [], False, None)],
            allows=[allow],
            features={"a": {"default": ["b/ok"]}},
        )
        self.assertEqual(ok, [])
        fwd_only = (
            '[[allow]]\nfrom = "a"\nto = "b"\nkinds = ["normal"]\n'
            'no_default_features_for = ["normal"]\n'
            'allowed_features = { normal = [] }\n'
            'allowed_forwarded_features = { normal = ["test-support"] }\n'
            'reason = "forward only"'
        )
        fwd_ok = self._fixture(
            members=["a", "b"],
            edges=[("a", "b", "normal", False, [], False, None)],
            allows=[fwd_only],
            features={"a": {"test-support": ["b/test-support"]}},
        )
        self.assertEqual(fwd_ok, [])
        inline_bad = self._fixture(
            members=["a", "b"],
            edges=[("a", "b", "normal", False, ["test-support"], False, None)],
            allows=[fwd_only],
            features={"a": {"test-support": ["b/test-support"]}},
        )
        self.assertTrue(
            any("disallowed feature(s) on a -> b (normal): test-support" in e for e in inline_bad),
            inline_bad,
        )

    def test_nested_cargo_config_and_path_package_git_dep_fail(self) -> None:
        nested = self._fixture(
            members=["api"],
            edges=[],
            allows=[],
            extra_files={"crates/api/.cargo/config.toml": "[build]\n"},
        )
        self.assertTrue(
            any("forbidden Cargo config override: crates/api/.cargo/config.toml" in e for e in nested),
            nested,
        )
        package_config = self._fixture(
            members=["api"],
            edges=[],
            allows=[],
            path_packages={"foo": "vendor/foo"},
            extra_files={
                "vendor/foo/Cargo.toml": "[package]\nname = \"foo\"\n",
                "vendor/foo/.cargo/config": "[build]\n",
            },
        )
        self.assertTrue(
            any("forbidden Cargo config override: vendor/foo/.cargo/config" in e for e in package_config),
            package_config,
        )
        git_dep = self._fixture(
            members=["api"],
            edges=[],
            allows=[],
            path_packages={"foo": "vendor/foo"},
            extra_files={
                "vendor/foo/Cargo.toml": (
                    "[package]\nname = \"foo\"\n"
                    "[target.'cfg(unix)'.build-dependencies]\nevil = { git = \"https://example.com/evil\" }\n"
                )
            },
        )
        self.assertTrue(
            any("git dependency forbidden in path package foo: evil ([target.cfg(unix).build-dependencies])" in e for e in git_dep),
            git_dep,
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=None, help="Repository root (defaults to script ancestor)")
    parser.add_argument("--policy", type=Path, default=None, help="Path to crate-edges.toml")
    parser.add_argument("--self-test", action="store_true", help="Run unit self-tests and exit")
    args = parser.parse_args(argv)

    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(CrateEdgeSelfTests)
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    root = (args.root or Path(__file__).resolve().parents[2]).resolve()
    policy_path = (args.policy or (root / DEFAULT_POLICY_REL)).resolve()
    policy = load_policy(policy_path)
    errors = check_tree(root, policy)
    if errors:
        print("crate-edges check failed:", file=sys.stderr)
        for err in errors:
            print(f"- {err}", file=sys.stderr)
        return 1
    print(
        f"crate-edges: OK ({len(policy.members)} workspace members, "
        f"{len(policy.allowed)} allow edges)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
