"""Crate-edge policy schema, validation, and loading (Python 3.11+)."""

from __future__ import annotations

import tomllib
from dataclasses import dataclass, field
from pathlib import Path

VALID_KINDS = frozenset({"normal", "optional", "dev", "build"})
DEFAULT_POLICY_REL = Path("tools/architecture/crate-edges.toml")

ALLOW_ROW_KEYS = frozenset(
    {
        "from",
        "to",
        "kinds",
        "no_default_features_for",
        "allowed_features",
        "allowed_forwarded_features",
        "default_activated",
        "reason",
    }
)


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


def _load_raw(path: Path) -> dict:
    with path.open("rb") as fh:
        raw = tomllib.load(fh)
    if raw.get("schema_version") != 1:
        raise ValueError(f"{path}: schema_version must be 1")
    return raw


def _string_map(raw: object, label: str, path: Path, names: str = "names") -> dict[str, str]:
    if not isinstance(raw, dict) or any(
        not isinstance(k, str) or not isinstance(v, str) or not k.strip() or not v.strip()
        for k, v in raw.items()
    ):
        raise ValueError(f"{path}: {label} must map {names} to relative paths")
    return dict(raw)


def _workspace_section(path: Path, raw: dict) -> tuple[frozenset[str], dict[str, str]]:
    ws = raw.get("workspace")
    if not isinstance(ws, dict):
        raise ValueError(f"{path}: missing [workspace] table")
    members = _nonempty_str_set(ws.get("members"), "workspace.members")
    if not members:
        raise ValueError(f"{path}: workspace.members must be non-empty")
    path_packages = _string_map(ws.get("path_packages", {}), "[workspace.path_packages]", path)
    if members & set(path_packages):
        raise ValueError(f"{path}: workspace.path_packages overlaps workspace.members")
    return members, path_packages


def _root_patches_section(path: Path, raw: dict) -> dict[str, str]:
    return _string_map(raw.get("root_patches", {}), "[root_patches]", path, "package names")


def _feature_map(
    path: Path, row: dict, kinds: frozenset[str], src: str, dst: str, key: str, *, non_dev: bool
) -> dict[str, frozenset[str]]:
    raw_feats = row.get(key, {})
    if not isinstance(raw_feats, dict):
        raise ValueError(f"{path}: allow({src}->{dst}).{key} must be a table")
    result: dict[str, frozenset[str]] = {}
    for kind_key, feat_list in raw_feats.items():
        bad = kind_key not in kinds or (non_dev and kind_key == "dev")
        if bad:
            tail = "must be a non-dev kind in kinds" if non_dev else "not in kinds"
            raise ValueError(f"{path}: allow({src}->{dst}).{key} key {kind_key!r} {tail}")
        result[kind_key] = _nonempty_str_set(feat_list, f"allow({src}->{dst}).{key}.{kind_key}")
    return result


def _allow_row(path: Path, row: object, members: frozenset[str], known: frozenset[str]) -> AllowRule:
    if not isinstance(row, dict):
        raise ValueError(f"{path}: [[allow]] entries must be tables")
    unknown_keys = set(row) - ALLOW_ROW_KEYS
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
        row.get("no_default_features_for", []), f"allow({src}->{dst}).no_default_features_for"
    )
    if not no_def <= kinds:
        raise ValueError(
            f"{path}: allow({src}->{dst}).no_default_features_for must be a subset of kinds"
        )
    feat_map = _feature_map(path, row, kinds, src, dst, "allowed_features", non_dev=False)
    fwd_map = _feature_map(path, row, kinds, src, dst, "allowed_forwarded_features", non_dev=True)
    default_activated = row.get("default_activated", False)
    if not isinstance(default_activated, bool):
        raise ValueError(f"{path}: allow({src}->{dst}).default_activated must be a boolean")
    if default_activated and "optional" not in kinds:
        raise ValueError(
            f"{path}: allow({src}->{dst}).default_activated requires the optional kind"
        )
    return AllowRule(
        src=src,
        dst=dst,
        kinds=kinds,
        no_default_features_for=no_def,
        allowed_features=feat_map,
        allowed_forwarded_features=fwd_map,
        default_activated=default_activated,
    )


def load_policy(path: Path) -> Policy:
    raw = _load_raw(path)
    members, path_packages = _workspace_section(path, raw)
    root_patches = _root_patches_section(path, raw)
    known = members | frozenset(path_packages)
    allowed: dict[tuple[str, str], AllowRule] = {}
    for row in raw.get("allow", []):
        rule = _allow_row(path, row, members, known)
        if (rule.src, rule.dst) in allowed:
            raise ValueError(f"{path}: duplicate [[allow]] rule for {rule.src} -> {rule.dst}")
        allowed[(rule.src, rule.dst)] = rule
    return Policy(
        members=members,
        path_packages=path_packages,
        root_patches=root_patches,
        allowed=allowed,
    )