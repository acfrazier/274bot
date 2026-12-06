"""Cargo subprocess helpers and Rustdoc JSON inventory access."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path
from typing import Any

from .spec import KIND_MAP, LINT_NAMES, ROOT, ROOT_MANIFEST


class InventoryError(Exception):
    pass


def run(
    command: list[str],
    *,
    cwd: Path,
    env: dict[str, str] | None = None,
    target_dir: Path | None = None,
) -> subprocess.CompletedProcess[str]:
    command_env = os.environ.copy() if env is None else env.copy()
    command_env["CARGO_BUILD_JOBS"] = "4"
    if target_dir is None:
        command_env.pop("CARGO_TARGET_DIR", None)
    else:
        command_env["CARGO_TARGET_DIR"] = str(target_dir)
    if command[0] == "cargo":
        command = ["nice", "-n", "10", *command]
    return subprocess.run(
        command,
        cwd=cwd,
        env=command_env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def cargo_target_directory() -> Path:
    result = run(
        [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
            str(ROOT_MANIFEST),
        ],
        cwd=ROOT,
    )
    if result.returncode != 0:
        raise InventoryError(f"cargo metadata failed for {ROOT_MANIFEST}:\n{result.stderr}")
    return Path(json.loads(result.stdout)["target_directory"])


def rustdoc_json(
    package_name: str, target_dir: Path, features: tuple[str, ...] = ()
) -> tuple[str, Path]:
    env = os.environ.copy()
    env["RUSTC_BOOTSTRAP"] = "1"
    command = [
        "cargo",
        "rustdoc",
        "--manifest-path",
        str(ROOT_MANIFEST),
        "--package",
        package_name,
    ]
    if features:
        command.extend(["--features", ",".join(features)])
    command.extend(
        [
            "--lib",
            "--",
            "-Z",
            "unstable-options",
            "--output-format",
            "json",
        ]
    )
    result = run(command, cwd=ROOT, env=env)
    if result.returncode != 0:
        raise InventoryError(
            f"cargo rustdoc failed for {package_name}:\n{result.stdout}{result.stderr}"
        )
    crate_name = package_name.replace("-", "_")
    path = target_dir / "doc" / f"{crate_name}.json"
    if not path.is_file():
        raise InventoryError(f"rustdoc did not create {path}")
    return package_name, path


def rustdoc_kind(item: dict[str, Any], fallback: str | None = None) -> str | None:
    inner = item.get("inner")
    if isinstance(inner, dict) and inner:
        return next(iter(inner))
    return fallback


def item_payload(item: dict[str, Any]) -> dict[str, Any]:
    inner = item.get("inner")
    if not isinstance(inner, dict) or not inner:
        return {}
    payload = next(iter(inner.values()))
    return payload if isinstance(payload, dict) else {}


def stable_value(value: Any) -> Any:
    if isinstance(value, dict):
        return {
            key: stable_value(entry)
            for key, entry in sorted(value.items())
            if key not in {"id", "crate_id", "span", "docs"}
        }
    if isinstance(value, list):
        return [stable_value(entry) for entry in value]
    return value


def item_declared_type(item: dict[str, Any], kind: str) -> Any | None:
    payload = item_payload(item)
    if kind == "struct_field":
        return payload.get("type")
    if kind in {"constant", "static", "assoc_const"}:
        return payload.get("type")
    if kind == "type_alias":
        return payload
    return None


class Rustdoc:
    def __init__(self, crate_name: str, path: Path) -> None:
        self.crate_name = crate_name
        self.path = path
        self.raw = json.loads(path.read_text(encoding="utf-8"))
        self.index: dict[str, dict[str, Any]] = {
            str(key): value for key, value in self.raw.get("index", {}).items()
        }
        self.paths: dict[str, dict[str, Any]] = {
            str(key): value for key, value in self.raw.get("paths", {}).items()
        }
        root = self.raw.get("root")
        if isinstance(root, dict):
            root = root.get("id")
        self.root_id = str(root)
        self.path_ids: dict[tuple[str, ...], list[str]] = {}
        for item_id, entry in self.paths.items():
            path_parts = entry.get("path")
            if isinstance(path_parts, list):
                self.path_ids.setdefault(tuple(str(part) for part in path_parts), []).append(item_id)

    def item(self, item_id: Any) -> dict[str, Any] | None:
        if isinstance(item_id, dict):
            item_id = item_id.get("id")
        if item_id is None:
            return None
        return self.index.get(str(item_id))

    def path_entry(self, item_id: Any) -> dict[str, Any] | None:
        if isinstance(item_id, dict):
            item_id = item_id.get("id")
        if item_id is None:
            return None
        return self.paths.get(str(item_id))

    def id_at_path(self, path: tuple[str, ...], wanted_kind: str | None = None) -> str | None:
        for item_id in self.path_ids.get(path, []):
            entry = self.paths.get(item_id, {})
            if wanted_kind is None or entry.get("kind") == wanted_kind:
                return item_id
        return None


def is_public(item: dict[str, Any], *, trait_member: bool = False) -> bool:
    visibility = item.get("visibility")
    if visibility == "public":
        return True
    return trait_member and visibility in {"default", None}


def normalize_kind(raw_kind: str | None) -> str | None:
    if raw_kind is None:
        return None
    key = raw_kind.lower().replace("-", "_").replace(" ", "_")
    return KIND_MAP.get(key)


def record_lint_kind(kind: str) -> str:
    if kind in LINT_NAMES:
        return kind
    return "inventory_only"