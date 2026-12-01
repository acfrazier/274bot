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
import subprocess
import sys
import tempfile
import unittest
from dataclasses import dataclass, field
from pathlib import Path

if sys.version_info < (3, 11):
    sys.stderr.write(
        f"check_crate_edges.py requires Python 3.11+ (found {sys.version.split()[0]})\n"
    )
    raise SystemExit(2)

import tomllib

VALID_KINDS = frozenset({"normal", "optional", "dev", "build"})
DEFAULT_POLICY_REL = Path("tools/architecture/crate-edges.toml")


@dataclass(frozen=True)
class AllowRule:
    src: str
    dst: str
    kinds: frozenset[str]
    no_default_features_for: frozenset[str] = field(default_factory=frozenset)
    allowed_features: dict[str, frozenset[str]] = field(default_factory=dict)
    allowed_forwarded_features: dict[str, frozenset[str]] = field(default_factory=dict)
    default_activated: bool = False


@dataclass(frozen=True)
class Policy:
    members: frozenset[str]
    path_packages: dict[str, str]
    root_patches: dict[str, str]
    allowed: dict[tuple[str, str], AllowRule]

    @property
    def local_names(self) -> frozenset[str]:
        return self.members | frozenset(self.path_packages)


def _nonempty_str_set(raw: object, label: str) -> frozenset[str]:
    if not isinstance(raw, list) or any(not isinstance(x, str) or not x.strip() for x in raw):
        raise ValueError(f"{label}: expected list of non-empty strings")
    return frozenset(raw)


def load_policy(path: Path) -> Policy:
    with path.open("rb") as fh:
        raw = tomllib.load(fh)
    if raw.get("schema_version") != 1:
        raise ValueError(f"{path}: schema_version must be 1")
    ws = raw.get("workspace")
    if not isinstance(ws, dict):
        raise ValueError(f"{path}: missing [workspace] table")
    members = _nonempty_str_set(ws.get("members"), "workspace.members")
    if not members:
        raise ValueError(f"{path}: workspace.members must be non-empty")

    path_packages = ws.get("path_packages", {})
    if not isinstance(path_packages, dict) or any(
        not isinstance(k, str) or not isinstance(v, str) or not k.strip() or not v.strip()
        for k, v in path_packages.items()
    ):
        raise ValueError(f"{path}: [workspace.path_packages] must map names to relative paths")
    if members & set(path_packages):
        raise ValueError(f"{path}: workspace.path_packages overlaps workspace.members")

    root_patches = raw.get("root_patches", {})
    if not isinstance(root_patches, dict) or any(
        not isinstance(k, str) or not isinstance(v, str) or not k.strip() or not v.strip()
        for k, v in root_patches.items()
    ):
        raise ValueError(f"{path}: [root_patches] must map package names to relative paths")

    known = members | set(path_packages)
    allowed: dict[tuple[str, str], AllowRule] = {}
    for row in raw.get("allow", []):
        if not isinstance(row, dict):
            raise ValueError(f"{path}: [[allow]] entries must be tables")
        unknown_keys = set(row) - {
            "from",
            "to",
            "kinds",
            "no_default_features_for",
            "allowed_features",
            "allowed_forwarded_features",
            "default_activated",
            "reason",
        }
        if unknown_keys:
            raise ValueError(f"{path}: unknown [[allow]] keys: {sorted(unknown_keys)}")
        src = row.get("from")
        dst = row.get("to")
        if src not in members or dst not in known or src == dst:
            raise ValueError(f"{path}: invalid [[allow]] endpoints {src!r} -> {dst!r}")
        kinds = _nonempty_str_set(row.get("kinds"), f"allow({src}->{dst}).kinds")
        if not kinds or not kinds <= VALID_KINDS:
            raise ValueError(f"{path}: invalid kinds for {src} -> {dst}: {sorted(kinds)}")
        reason = row.get("reason")
        if not isinstance(reason, str) or not reason.strip():
            raise ValueError(f"{path}: allow({src}->{dst}) requires a non-empty reason")
        no_def = _nonempty_str_set(
            row.get("no_default_features_for", []),
            f"allow({src}->{dst}).no_default_features_for",
        )
        if not no_def <= kinds:
            raise ValueError(
                f"{path}: allow({src}->{dst}).no_default_features_for must be a subset of kinds"
            )
        raw_feats = row.get("allowed_features", {})
        if not isinstance(raw_feats, dict):
            raise ValueError(f"{path}: allow({src}->{dst}).allowed_features must be a table")
        feat_map: dict[str, frozenset[str]] = {}
        for kind_key, feat_list in raw_feats.items():
            if kind_key not in kinds:
                raise ValueError(
                    f"{path}: allow({src}->{dst}).allowed_features key {kind_key!r} not in kinds"
                )
            feat_map[kind_key] = _nonempty_str_set(
                feat_list, f"allow({src}->{dst}).allowed_features.{kind_key}"
            )
        raw_fwd_feats = row.get("allowed_forwarded_features", {})
        if not isinstance(raw_fwd_feats, dict):
            raise ValueError(
                f"{path}: allow({src}->{dst}).allowed_forwarded_features must be a table"
            )
        fwd_feat_map: dict[str, frozenset[str]] = {}
        for kind_key, feat_list in raw_fwd_feats.items():
            if kind_key not in kinds or kind_key == "dev":
                raise ValueError(
                    f"{path}: allow({src}->{dst}).allowed_forwarded_features key {kind_key!r} must be a non-dev kind in kinds"
                )
            fwd_feat_map[kind_key] = _nonempty_str_set(
                feat_list, f"allow({src}->{dst}).allowed_forwarded_features.{kind_key}"
            )
        default_activated = row.get("default_activated", False)
        if not isinstance(default_activated, bool):
            raise ValueError(f"{path}: allow({src}->{dst}).default_activated must be a boolean")
        if default_activated and "optional" not in kinds:
            raise ValueError(
                f"{path}: allow({src}->{dst}).default_activated requires the optional kind"
            )
        if (src, dst) in allowed:
            raise ValueError(f"{path}: duplicate [[allow]] rule for {src} -> {dst}")
        allowed[(src, dst)] = AllowRule(
            src=src,
            dst=dst,
            kinds=kinds,
            no_default_features_for=no_def,
            allowed_features=feat_map,
            allowed_forwarded_features=fwd_feat_map,
            default_activated=default_activated,
        )

    return Policy(
        members=members,
        path_packages=dict(path_packages),
        root_patches=dict(root_patches),
        allowed=allowed,
    )


def run_cargo_metadata(root: Path) -> dict:
    cmd = [
        "cargo",
        "metadata",
        "--manifest-path",
        str(root / "Cargo.toml"),
        "--no-deps",
        "--format-version",
        "1",
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"cargo metadata failed ({proc.returncode}): {proc.stderr.strip()}")
    return json.loads(proc.stdout)


CONFIG_NAMES = (".cargo/config", ".cargo/config.toml")
DEPENDENCY_TABLES = (
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
)
APPROVED_PATCH_SOURCE = "crates-io"


def _within(path: Path, root: Path) -> bool:
    try:
        return path.resolve().is_relative_to(root)
    except OSError:
        return False


def check_config_overrides(root: Path, dirs: set[Path]) -> list[str]:
    """Refuse Cargo config files in every directory Cargo reads when run from a
    checked directory: the directory itself and each ancestor up to the root."""
    root = root.resolve()
    visited: set[Path] = set()
    errors: list[str] = []
    for start in sorted(dirs | {root}):
        current = start.resolve()
        while _within(current, root) and current not in visited:
            visited.add(current)
            for cfg_name in CONFIG_NAMES:
                if (current / cfg_name).exists():
                    rel = (current / cfg_name).relative_to(root)
                    errors.append(f"forbidden Cargo config override: {rel.as_posix()}")
            if current == root:
                break
            current = current.parent
    return errors


def _dependency_tables(doc: dict) -> list[tuple[str, dict]]:
    tables: list[tuple[str, dict]] = []
    for name in DEPENDENCY_TABLES:
        if isinstance(doc.get(name), dict):
            tables.append((name, doc[name]))
    workspace = doc.get("workspace")
    if isinstance(workspace, dict) and isinstance(workspace.get("dependencies"), dict):
        tables.append(("workspace.dependencies", workspace["dependencies"]))
    targets = doc.get("target")
    if isinstance(targets, dict):
        for target, body in targets.items():
            if not isinstance(body, dict):
                continue
            for name in DEPENDENCY_TABLES:
                if isinstance(body.get(name), dict):
                    tables.append((f"target.{target}.{name}", body[name]))
    return tables


def check_path_package_manifests(root: Path, policy: Policy) -> list[str]:
    """Refuse git sources declared by approved non-member local packages."""
    errors: list[str] = []
    rel_dirs = {**policy.path_packages, **policy.root_patches}
    for label, rel in sorted(rel_dirs.items()):
        manifest = root / rel / "Cargo.toml"
        if not manifest.is_file():
            errors.append(f"missing manifest for path package {label}: {rel}/Cargo.toml")
            continue
        with manifest.open("rb") as fh:
            doc = tomllib.load(fh)
        for table_name, table in _dependency_tables(doc):
            for dep, spec in sorted(table.items()):
                if isinstance(spec, dict) and "git" in spec:
                    errors.append(
                        f"git dependency forbidden in path package {label}: "
                        f"{dep} ([{table_name}])"
                    )
    return errors


def check_root_manifest(root: Path, policy: Policy) -> list[str]:
    errors: list[str] = []
    manifest_path = root / "Cargo.toml"
    if not manifest_path.is_file():
        return [f"missing root Cargo.toml at {manifest_path}"]
    with manifest_path.open("rb") as fh:
        doc = tomllib.load(fh)

    actual_patches: dict[str, str] = {}
    patches = doc.get("patch", {})
    if isinstance(patches, dict):
        for source, table in patches.items():
            if not isinstance(table, dict):
                errors.append(f"Cargo.toml: [patch.{source}] must be a table")
                continue
            if source != APPROVED_PATCH_SOURCE:
                errors.append(
                    f"Cargo.toml: [patch.{source}] is forbidden; only "
                    f"[patch.{APPROVED_PATCH_SOURCE}] may carry path patches"
                )
                continue
            for name, spec in table.items():
                if not isinstance(spec, dict) or set(spec) != {"path"} or not isinstance(
                    spec["path"], str
                ):
                    errors.append(
                        f"Cargo.toml: [patch.{source}].{name} must be a table with only `path`"
                    )
                    continue
                actual_patches[name] = spec["path"]
    if "replace" in doc and doc["replace"]:
        errors.append("Cargo.toml: [replace] overrides are forbidden")

    for name, rel_path in sorted(actual_patches.items()):
        expected = policy.root_patches.get(name)
        if expected is None:
            errors.append(f"unlisted root patch: {name} = {rel_path!r}")
        elif expected != rel_path:
            errors.append(
                f"root patch path mismatch for {name}: expected {expected!r}, got {rel_path!r}"
            )
    for name in sorted(set(policy.root_patches) - set(actual_patches)):
        errors.append(f"stale root_patches entry in policy: {name}")
    return errors


def default_activated_aliases(features: dict[str, list[str]]) -> set[str]:
    """Dependency aliases that the `default` feature enables, transitively."""
    activated: set[str] = set()
    seen: set[str] = set()
    stack = ["default"] if "default" in features else []
    while stack:
        name = stack.pop()
        if name in seen:
            continue
        seen.add(name)
        for item in features.get(name, ()):
            if item.startswith("dep:"):
                activated.add(item[4:])
            elif "/" in item:
                alias = item.split("/", 1)[0]
                if not alias.endswith("?"):
                    activated.add(alias)
            elif item in features:
                stack.append(item)
            else:
                activated.add(item)
    return activated


def forwarded_features(features: dict[str, list[str]]) -> dict[str, set[str]]:
    """Map dependency alias -> features that any feature of this package forwards."""
    forwarded: dict[str, set[str]] = {}
    for items in features.values():
        for item in items:
            if "/" in item and not item.startswith("dep:"):
                alias, feat = item.split("/", 1)
                forwarded.setdefault(alias.rstrip("?"), set()).add(feat)
    return forwarded


def find_cycles(edges: set[tuple[str, str]]) -> list[list[str]]:
    adj: dict[str, list[str]] = {}
    for src, dst in sorted(edges):
        adj.setdefault(src, []).append(dst)
    state: dict[str, int] = {}  # 0/absent=unvisited, 1=visiting, 2=done
    stack: list[str] = []
    cycles: list[list[str]] = []

    def dfs(node: str) -> None:
        state[node] = 1
        stack.append(node)
        for nxt in adj.get(node, ()):
            nxt_state = state.get(nxt, 0)
            if nxt_state == 1:
                idx = stack.index(nxt)
                cycles.append([*stack[idx:], nxt])
            elif nxt_state == 0:
                dfs(nxt)
        stack.pop()
        state[node] = 2

    for node in sorted(adj):
        if state.get(node, 0) == 0:
            dfs(node)
    return cycles


def check_tree(
    root: Path,
    policy: Policy,
    metadata: dict | None = None,
) -> list[str]:
    errors = check_root_manifest(root, policy)
    errors += check_path_package_manifests(root, policy)
    if metadata is None:
        metadata = run_cargo_metadata(root)

    ws_ids = set(metadata.get("workspace_members", ()))
    pkgs = {p["id"]: p for p in metadata.get("packages", ())}
    ws_pkgs = [pkgs[pid] for pid in ws_ids if pid in pkgs]
    actual_members = {p["name"] for p in ws_pkgs}

    extra_members = sorted(actual_members - policy.members)
    missing_members = sorted(policy.members - actual_members)
    if extra_members:
        errors.append(
            "workspace member(s) missing from crate-edges.toml [workspace].members: "
            + ", ".join(extra_members)
        )
    if missing_members:
        errors.append(
            "crate-edges.toml lists absent workspace member(s): " + ", ".join(missing_members)
        )

    root_resolved = root.resolve()
    config_dirs = {root_resolved / rel for rel in policy.path_packages.values()}
    config_dirs |= {root_resolved / rel for rel in policy.root_patches.values()}
    for pkg in ws_pkgs:
        manifest = pkg.get("manifest_path")
        if manifest:
            config_dirs.add(Path(manifest).parent)
    errors += check_config_overrides(root, config_dirs)
    seen_triples: set[tuple[str, str, str]] = set()
    default_hits: set[tuple[str, str]] = set()
    non_dev_edges: set[tuple[str, str]] = set()

    for pkg in sorted(ws_pkgs, key=lambda p: p["name"]):
        src = pkg["name"]
        pkg_features = pkg.get("features") or {}
        default_aliases = default_activated_aliases(pkg_features)
        forwarded = forwarded_features(pkg_features)
        for dep in pkg.get("dependencies", ()):
            dst = dep["name"]
            source = dep.get("source")
            raw_kind = dep.get("kind") or "normal"
            kind = "optional" if (raw_kind == "normal" and dep.get("optional")) else raw_kind
            dep_path = dep.get("path")

            if source and str(source).startswith("git+"):
                errors.append(f"git dependency forbidden: {src} -> {dst} ({source})")
                continue

            is_local = dep_path is not None or dst in policy.local_names
            if not is_local:
                continue

            if dep_path is not None:
                try:
                    resolved_dep = Path(dep_path).resolve()
                    if not resolved_dep.is_relative_to(root_resolved):
                        errors.append(
                            f"local path dependency escapes workspace root: {src} -> {dst} ({dep_path})"
                        )
                        continue
                except OSError:
                    errors.append(f"unresolvable path dependency: {src} -> {dst} ({dep_path})")
                    continue

            if src == dst:
                if kind != "dev":
                    errors.append(f"non-dev self-dependency forbidden: {src} -> {dst} ({kind})")
                continue

            if kind != "dev":
                non_dev_edges.add((src, dst))

            seen_triples.add((src, dst, kind))
            rule = policy.allowed.get((src, dst))
            if rule is None:
                errors.append(f"disallowed crate edge: {src} -> {dst} ({kind})")
                continue
            if kind not in rule.kinds:
                errors.append(
                    f"disallowed crate edge kind: {src} -> {dst} is {kind}, "
                    f"allowed kinds: {sorted(rule.kinds)}"
                )
                continue
            if kind in rule.no_default_features_for and dep.get("uses_default_features", True):
                errors.append(
                    f"default-features must be false on {src} -> {dst} ({kind})"
                )
            if kind in rule.allowed_features:
                allowed_feats = rule.allowed_features[kind]
                actual_feats = set(dep.get("features", ()))
                forbidden_feats = sorted(actual_feats - allowed_feats)
                if forbidden_feats:
                    errors.append(
                        f"disallowed feature(s) on {src} -> {dst} ({kind}): "
                        + ", ".join(forbidden_feats)
                    )
            if kind != "dev" and (
                kind in rule.allowed_features or kind in rule.allowed_forwarded_features
            ):
                alias = dep.get("rename") or dst
                allowed_fwd = rule.allowed_features.get(kind, frozenset()) | rule.allowed_forwarded_features.get(
                    kind, frozenset()
                )
                forbidden_fwd = sorted(forwarded.get(alias, set()) - allowed_fwd)
                if forbidden_fwd:
                    errors.append(
                        f"disallowed feature(s) forwarded by {src} features to {dst} "
                        f"({kind}): " + ", ".join(forbidden_fwd)
                    )
            if kind == "optional":
                alias = dep.get("rename") or dst
                if alias in default_aliases:
                    default_hits.add((src, dst))
                    if not rule.default_activated:
                        errors.append(
                            f"default feature of {src} activates optional edge {src} -> {dst}; "
                            "set default_activated = true in crate-edges.toml if intended"
                        )

    for (src, dst), rule in sorted(policy.allowed.items()):
        if rule.default_activated and (src, dst) not in default_hits:
            errors.append(
                f"stale default_activated in crate-edges.toml: {src} -> {dst} "
                "is not enabled by the default feature"
            )

    for cycle in find_cycles(non_dev_edges):
        errors.append("non-dev dependency cycle: " + " -> ".join(cycle))

    expected_triples = {
        (src, dst, kind)
        for (src, dst), rule in policy.allowed.items()
        for kind in rule.kinds
    }
    for src, dst, kind in sorted(expected_triples - seen_triples):
        errors.append(f"stale [[allow]] rule in crate-edges.toml: {src} -> {dst} ({kind})")

    return sorted(set(errors))


class CrateEdgeSelfTests(unittest.TestCase):
    def _fixture(
        self,
        *,
        members: list[str],
        edges: list[tuple[str, str, str, bool, list[str], bool, str | None]],
        allows: list[str],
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
