"""Crate-edge DAG checks over `cargo metadata` output (Python 3.11+)."""

from __future__ import annotations

import json
import subprocess
import tomllib
from pathlib import Path

from .policy import Policy

CONFIG_NAMES = (".cargo/config", ".cargo/config.toml")
DEPENDENCY_TABLES = (
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
)
APPROVED_PATCH_SOURCE = "crates-io"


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


def _within(path: Path, root: Path) -> bool:
    try:
        return path.resolve().is_relative_to(root)
    except OSError:
        return False


def _config_errors_in_dir(current: Path, root: Path, errors: list[str]) -> None:
    for cfg_name in CONFIG_NAMES:
        if (current / cfg_name).exists():
            rel = (current / cfg_name).relative_to(root)
            errors.append(f"forbidden Cargo config override: {rel.as_posix()}")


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
            _config_errors_in_dir(current, root, errors)
            if current == root:
                break
            current = current.parent
    return errors


def _target_dep_tables(target: str, body: dict, tables: list[tuple[str, dict]]) -> None:
    if not isinstance(body, dict):
        return
    for name in DEPENDENCY_TABLES:
        if isinstance(body.get(name), dict):
            tables.append((f"target.{target}.{name}", body[name]))


def _dependency_tables(doc: dict) -> list[tuple[str, dict]]:
    tables: list[tuple[str, dict]] = []
    for name in DEPENDENCY_TABLES:
        if isinstance(doc.get(name), dict):
            tables.append((name, doc[name]))
    workspace = doc.get("workspace")
    if isinstance(workspace, dict) and isinstance(workspace.get("dependencies"), dict):
        tables.append(("workspace.dependencies", workspace["dependencies"]))
    for target, body in (doc.get("target") or {}).items():
        _target_dep_tables(target, body, tables)
    return tables


def check_path_package_manifests(root: Path, policy: Policy) -> list[str]:
    """Refuse git sources declared by approved non-member local packages."""
    errors: list[str] = []
    rel_dirs = {**policy.path_packages, **policy.root_patches}
    for label, rel in sorted(rel_dirs.items()):
        errors.extend(_path_package_errors(root, label, rel))
    return errors


def _path_package_errors(root: Path, label: str, rel: str) -> list[str]:
    manifest = root / rel / "Cargo.toml"
    if not manifest.is_file():
        return [f"missing manifest for path package {label}: {rel}/Cargo.toml"]
    with manifest.open("rb") as fh:
        doc = tomllib.load(fh)
    errors: list[str] = []
    for table_name, table in _dependency_tables(doc):
        for dep, spec in sorted(table.items()):
            if isinstance(spec, dict) and "git" in spec:
                errors.append(
                    f"git dependency forbidden in path package {label}: "
                    f"{dep} ([{table_name}])"
                )
    return errors


def _patch_table_errors(source: str, table: object, actual_patches: dict[str, str]) -> list[str]:
    errors: list[str] = []
    if not isinstance(table, dict):
        return [f"Cargo.toml: [patch.{source}] must be a table"]
    if source != APPROVED_PATCH_SOURCE:
        return [
            f"Cargo.toml: [patch.{source}] is forbidden; only "
            f"[patch.{APPROVED_PATCH_SOURCE}] may carry path patches"
        ]
    for name, spec in table.items():
        if not isinstance(spec, dict) or set(spec) != {"path"} or not isinstance(spec["path"], str):
            errors.append(
                f"Cargo.toml: [patch.{source}].{name} must be a table with only `path`"
            )
            continue
        actual_patches[name] = spec["path"]
    return errors


def _patch_errors(doc: dict) -> tuple[list[str], dict[str, str]]:
    errors: list[str] = []
    actual_patches: dict[str, str] = {}
    patches = doc.get("patch", {})
    if isinstance(patches, dict):
        for source, table in patches.items():
            sub = _patch_table_errors(source, table, actual_patches)
            errors.extend(sub)
    if "replace" in doc and doc["replace"]:
        errors.append("Cargo.toml: [replace] overrides are forbidden")
    return errors, actual_patches


def _patch_policy_errors(actual_patches: dict[str, str], policy: Policy) -> list[str]:
    errors: list[str] = []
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


def check_root_manifest(root: Path, policy: Policy) -> list[str]:
    manifest_path = root / "Cargo.toml"
    if not manifest_path.is_file():
        return [f"missing root Cargo.toml at {manifest_path}"]
    with manifest_path.open("rb") as fh:
        doc = tomllib.load(fh)
    errors, actual_patches = _patch_errors(doc)
    errors.extend(_patch_policy_errors(actual_patches, policy))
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
            _activate_feature(item, features, activated, stack)
    return activated


def _activate_feature(
    item: str, features: dict[str, list[str]], activated: set[str], stack: list[str]
) -> None:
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


def _dep_kind(dep: dict) -> str:
    raw_kind = dep.get("kind") or "normal"
    if raw_kind == "normal" and dep.get("optional"):
        return "optional"
    return raw_kind


def _dep_path_error(src: str, dst: str, dep_path: str, root_resolved: Path) -> str | None:
    try:
        resolved_dep = Path(dep_path).resolve()
    except OSError:
        return f"unresolvable path dependency: {src} -> {dst} ({dep_path})"
    if not resolved_dep.is_relative_to(root_resolved):
        return f"local path dependency escapes workspace root: {src} -> {dst} ({dep_path})"
    return None


def _check_rule_errors(
    src: str,
    dst: str,
    dep: dict,
    kind: str,
    rule,
    *,
    forwarded: dict[str, set[str]],
    default_aliases: set[str],
    default_hits: set[tuple[str, str]],
) -> list[str]:
    errors: list[str] = []
    if kind in rule.no_default_features_for and dep.get("uses_default_features", True):
        errors.append(f"default-features must be false on {src} -> {dst} ({kind})")
    if kind in rule.allowed_features:
        allowed_feats = rule.allowed_features[kind]
        forbidden_feats = sorted(set(dep.get("features", ())) - allowed_feats)
        if forbidden_feats:
            errors.append(
                f"disallowed feature(s) on {src} -> {dst} ({kind}): " + ", ".join(forbidden_feats)
            )
    if kind != "dev" and (kind in rule.allowed_features or kind in rule.allowed_forwarded_features):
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
    return errors


def _dep_gate(
    src: str, dep: dict, kind: str, policy: Policy, root_resolved: Path
) -> list[str] | None:
    """Return None to continue edge checks, or a list (possibly empty) to stop."""
    dst = dep["name"]
    source = dep.get("source")
    dep_path = dep.get("path")
    if source and str(source).startswith("git+"):
        return [f"git dependency forbidden: {src} -> {dst} ({source})"]
    if dep_path is None and dst not in policy.local_names:
        return []
    if dep_path is not None:
        path_err = _dep_path_error(src, dst, dep_path, root_resolved)
        if path_err:
            return [path_err]
    if src == dst:
        return (
            [f"non-dev self-dependency forbidden: {src} -> {dst} ({kind})"]
            if kind != "dev"
            else []
        )
    return None


def _check_dep_edge(
    src: str,
    dep: dict,
    policy: Policy,
    root_resolved: Path,
    forwarded: dict[str, set[str]],
    default_aliases: set[str],
    *,
    seen_triples: set[tuple[str, str, str]],
    non_dev_edges: set[tuple[str, str]],
    default_hits: set[tuple[str, str]],
) -> list[str]:
    dst = dep["name"]
    kind = _dep_kind(dep)
    gate = _dep_gate(src, dep, kind, policy, root_resolved)
    if gate is not None:
        return gate
    if kind != "dev":
        non_dev_edges.add((src, dst))
    seen_triples.add((src, dst, kind))
    rule = policy.allowed.get((src, dst))
    if rule is None:
        return [f"disallowed crate edge: {src} -> {dst} ({kind})"]
    if kind not in rule.kinds:
        return [
            f"disallowed crate edge kind: {src} -> {dst} is {kind}, "
            f"allowed kinds: {sorted(rule.kinds)}"
        ]
    return _check_rule_errors(
        src, dst, dep, kind, rule,
        forwarded=forwarded, default_aliases=default_aliases, default_hits=default_hits,
    )


def _member_errors(policy: Policy, actual_members: set[str]) -> list[str]:
    errors: list[str] = []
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
    return errors


def _config_dirs(policy: Policy, ws_pkgs: list[dict], root_resolved: Path) -> set[Path]:
    dirs = {root_resolved / rel for rel in policy.path_packages.values()}
    dirs |= {root_resolved / rel for rel in policy.root_patches.values()}
    for pkg in ws_pkgs:
        manifest = pkg.get("manifest_path")
        if manifest:
            dirs.add(Path(manifest).parent)
    return dirs


def _stale_default_errors(policy: Policy, default_hits: set[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    for (src, dst), rule in sorted(policy.allowed.items()):
        if rule.default_activated and (src, dst) not in default_hits:
            errors.append(
                f"stale default_activated in crate-edges.toml: {src} -> {dst} "
                "is not enabled by the default feature"
            )
    return errors


def _stale_rule_errors(policy: Policy, seen_triples: set[tuple[str, str, str]]) -> list[str]:
    expected_triples = {
        (src, dst, kind) for (src, dst), rule in policy.allowed.items() for kind in rule.kinds
    }
    return [
        f"stale [[allow]] rule in crate-edges.toml: {src} -> {dst} ({kind})"
        for src, dst, kind in sorted(expected_triples - seen_triples)
    ]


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
    errors += _member_errors(policy, actual_members)

    root_resolved = root.resolve()
    errors += check_config_overrides(root, _config_dirs(policy, ws_pkgs, root_resolved))

    seen_triples: set[tuple[str, str, str]] = set()
    default_hits: set[tuple[str, str]] = set()
    non_dev_edges: set[tuple[str, str]] = set()
    for pkg in sorted(ws_pkgs, key=lambda p: p["name"]):
        src = pkg["name"]
        pkg_features = pkg.get("features") or {}
        default_aliases = default_activated_aliases(pkg_features)
        forwarded = forwarded_features(pkg_features)
        for dep in pkg.get("dependencies", ()):
            errors += _check_dep_edge(
                src, dep, policy, root_resolved, forwarded, default_aliases,
                seen_triples=seen_triples, non_dev_edges=non_dev_edges, default_hits=default_hits,
            )
    errors += _stale_default_errors(policy, default_hits)
    for cycle in find_cycles(non_dev_edges):
        errors.append("non-dev dependency cycle: " + " -> ".join(cycle))
    errors += _stale_rule_errors(policy, seen_triples)
    return sorted(set(errors))