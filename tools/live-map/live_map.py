#!/usr/bin/env python3
"""Print live cells that cover changed paths in a Git diff."""
from __future__ import annotations

import argparse
import ast
import fnmatch
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
from dataclasses import asdict, dataclass
from functools import lru_cache
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
MAP_PATH = Path(__file__).with_name("map.toml")
_CELL_NAME = re.compile(r"[A-Za-z0-9_.:-]+\Z")
UPSTREAM_CASES_PATH = Path(__file__).with_name("upstream-cases.json")
UPSTREAM_CASES_RELATIVE_PATH = "tools/live-map/upstream-cases.json"
UPSTREAM_RUNNER_CELL = "host.upstream-e2e-adopted"
CLIENT_SUBMODULE_PATH = "vendor/fr-client-rust"

# These paths affect the shared ABI, Load runtime, or upstream test harness.
# Family-specific behavior remains mapped by upstream-cases.json.
UPSTREAM_SHARED_PATH_GLOBS = (
    "crates/script-js/compat-js/abi-contract.json",
    "crates/script-js/compat-js/abi-contract.cjs",
    "crates/script-js/compat-js/generate.cjs",
    "crates/script-js/schema/isolate.fbs",
    "crates/script-js/src/library/**",
    "crates/script-js/src/materialize/**",
    "crates/script-js/src/runtime/**",
    "crates/script-js/src/shim/**",
    "crates/script-js/src/wire/**",
    "crates/script-js/src/surface.rs",
    "crates/script/src/native/abi.rs",
    "crates/script/src/native/request.rs",
    "crates/script/src/slot.rs",
    "crates/script/src/slot/**",
    "crates/host-play/src/play_scripts.rs",
    "crates/host-play/src/script_runtime.rs",
    "crates/host-play/tests/upstream_e2e.rs",
    "crates/host-play/tests/upstream_e2e/**",
)


class MapError(ValueError):
    """The mapping file does not match the supported format."""


@dataclass(frozen=True)
class Cell:
    name: str
    command: str
    selector: str


@dataclass(frozen=True)
class UpstreamCase:
    id: str
    path: str
    family: str
    capabilities: tuple[str, ...]
    deadline_seconds: int
    gate_class: str
    eligibility: str
    reason: str
    family_paths: tuple[str, ...]
    sha256: str | None = None


@dataclass(frozen=True)
class UpstreamManifest:
    pin: str
    abi_pin: str
    cases: tuple[UpstreamCase, ...]


@dataclass(frozen=True)
class Plan:
    cells: tuple[Cell, ...]
    uncovered: tuple[str, ...]
    unclassified: tuple[str, ...]
    not_live: tuple[str, ...]
    upstream_cases: tuple[UpstreamCase, ...] = ()
    upstream_runner: Cell | None = None

def _array_end(text: str) -> bool:
    """Return true when a possibly multiline array has closed."""
    quote = False
    escaped = False
    depth = 0
    for char in text:
        if quote:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                quote = False
        elif char == '"':
            quote = True
        elif char == "[":
            depth += 1
        elif char == "]":
            depth -= 1
            if depth == 0:
                return True
    return False


def _load_toml_310(path: Path) -> dict[str, Any]:
    """Read the small TOML subset used by map.toml on Python 3.10."""
    data: dict[str, Any] = {"cover": []}
    section: dict[str, Any] | None = None
    current_cover: dict[str, Any] | None = None
    lines = path.read_text(encoding="utf-8").splitlines()
    index = 0
    while index < len(lines):
        line = lines[index].strip()
        index += 1
        if not line or line.startswith("#"):
            continue
        if line == "[[cover]]":
            current_cover = {}
            data["cover"].append(current_cover)
            section = current_cover
            continue
        if line.startswith("[") and line.endswith("]"):
            name = line[1:-1]
            if name not in ("live", "not_live"):
                raise MapError(f"unsupported TOML section: {line}")
            section = {}
            data[name] = section
            current_cover = None
            continue
        if section is None or "=" not in line:
            raise MapError(f"invalid TOML line {index}: {line}")
        key, value = (part.strip() for part in line.split("=", 1))
        if value.startswith("[") and not _array_end(value):
            parts = [value]
            while index < len(lines) and not _array_end("\n".join(parts)):
                parts.append(lines[index])
                index += 1
            if not _array_end("\n".join(parts)):
                raise MapError(f"unterminated array for {key}")
            value = "\n".join(parts)
        try:
            parsed = ast.literal_eval(value)
        except (SyntaxError, ValueError) as error:
            raise MapError(f"invalid value for {key}: {error}") from error
        section[key] = parsed
    return data


def load_map(path: Path = MAP_PATH) -> dict[str, Any]:
    try:
        import tomllib
    except ModuleNotFoundError:
        raw = _load_toml_310(path)
    else:
        with path.open("rb") as stream:
            raw = tomllib.load(stream)
    return validate_map(raw)

def _cell_fields(cell_spec: str, label: str) -> Cell:
    parts = [part.strip() for part in cell_spec.split("|", 2)]
    if len(parts) not in (2, 3):
        raise MapError(f"{label} has a cell without name|command[|selector]")
    name, command = parts[:2]
    if not _CELL_NAME.fullmatch(name) or not command:
        raise MapError(f"{label} has an invalid cell: {cell_spec!r}")
    selector = parts[2] if len(parts) == 3 else _test_selector_from_command(command)
    if not selector:
        raise MapError(f"cell {name!r} needs a cargo-test selector")
    try:
        selector_args = shlex.split(selector)
    except ValueError as error:
        raise MapError(f"cell {name!r} has an invalid selector: {error}") from error
    if not selector_args or selector_args[:2] == ["cargo", "test"]:
        raise MapError(f"cell {name!r} selector must contain cargo test arguments only")
    return Cell(name, command, selector)


def _test_selector_from_command(command: str) -> str:
    try:
        tokens = shlex.split(command)
    except ValueError as error:
        raise MapError(f"invalid cell command: {error}") from error
    for index in range(len(tokens) - 1):
        if tokens[index : index + 2] != ["cargo", "test"]:
            continue
        args = tokens[index + 2 :]
        if "--" in args:
            split = args.index("--")
            cargo_args = args[:split]
            test_args = [
                arg
                for arg in args[split + 1 :]
                if arg != "--nocapture" and not arg.startswith("--test-threads=")
            ]
            return shlex.join([*cargo_args, "--", *test_args])
        return shlex.join(args)
    return ""


def _cell_registry(config: dict[str, Any]) -> dict[str, Cell]:
    cells: dict[str, Cell] = {}
    names: dict[str, Cell] = {}
    for index, row in enumerate(config["cover"]):
        for cell_spec in row["cells"]:
            cell = _cell_fields(cell_spec, f"cover row {index + 1}")
            if cell.name in names and names[cell.name] != cell:
                raise MapError(f"cell {cell.name!r} has conflicting commands or selectors")
            names[cell.name] = cell
            previous = cells.get(cell.command)
            if previous is not None and previous.selector != cell.selector:
                raise MapError(
                    f"command {cell.command!r} has conflicting test selectors"
                )
            if previous is None or cell.name < previous.name:
                cells[cell.command] = cell
    return cells


def verify_cells(config: dict[str, Any]) -> int:
    isohome_value = os.environ.get("ISOHOME")
    if not isohome_value:
        print(
            "live-map: set ISOHOME in your local lab.env to the absolute isohome executable",
            file=sys.stderr,
        )
        return 2
    isohome = Path(isohome_value)
    if (
        not isohome.is_absolute()
        or not isohome.is_file()
        or not os.access(isohome, os.X_OK)
    ):
        print(
            f"live-map: ISOHOME must name the absolute executable isohome wrapper: {isohome}",
            file=sys.stderr,
        )
        return 2
    failures = 0
    cells = _cell_registry(config)
    print(f"Verifying test selectors for {len(cells)} unique commands")
    for cell in sorted(cells.values(), key=lambda item: item.name):
        selector_args = shlex.split(cell.selector)
        if "--" in selector_args:
            split = selector_args.index("--")
            command_args = [
                *selector_args[:split],
                "--",
                *selector_args[split + 1 :],
                "--list",
            ]
        else:
            command_args = [*selector_args, "--", "--list"]
        command = [str(isohome), "nice", "-n", "10", "cargo", "test", *command_args]
        print(f"\n[{cell.name}] {shlex.join(command)}")
        result = subprocess.run(command, cwd=ROOT, check=False, capture_output=True, text=True)
        output = f"{result.stdout}{result.stderr}"
        selected = [
            line.split(": ", 1)[0].strip()
            for line in output.splitlines()
            if ": test" in line and line.split(": ", 1)[1].strip().startswith("test")
        ]
        for name in selected:
            print(f"  {name}")
        print(f"  selected tests: {len(selected)}; exit: {result.returncode}")
        if result.returncode or not selected:
            failures += 1
            print(output, file=sys.stderr, end="" if output.endswith("\n") else "\n")
    print(f"\nSelector result: {len(cells) - failures}/{len(cells)} cells select at least one test")
    return 1 if failures else 0


def validate_map(raw: dict[str, Any]) -> dict[str, Any]:
    if set(raw) != {"live", "not_live", "cover"}:
        raise MapError("map.toml must contain only live, not_live, and cover")
    for section_name in ("live", "not_live"):
        section = raw[section_name]
        allowed = {"globs"} if section_name == "live" else {"globs", "exceptions"}
        if not isinstance(section, dict) or "globs" not in section or set(section) - allowed:
            raise MapError(f"[{section_name}] has invalid fields")
        _validate_globs(section["globs"], section_name)
        if "exceptions" in section:
            _validate_globs(section["exceptions"], f"{section_name}.exceptions")
    if not isinstance(raw["cover"], list):
        raise MapError("cover must be an array of tables")
    for index, row in enumerate(raw["cover"]):
        if not isinstance(row, dict) or set(row) != {"globs", "cells"}:
            raise MapError(f"cover row {index + 1} must define globs and cells")
        _validate_globs(row["globs"], f"cover row {index + 1}")
        if not isinstance(row["cells"], list) or not row["cells"]:
            raise MapError(f"cover row {index + 1} must define at least one cell")
        for cell_spec in row["cells"]:
            if not isinstance(cell_spec, str):
                raise MapError(f"cover row {index + 1} has a cell that is not a string")
            _cell_fields(cell_spec, f"cover row {index + 1}")
    _cell_registry(raw)
    return raw


def _validate_globs(globs: Any, label: str) -> None:
    if not isinstance(globs, list) or not globs:
        raise MapError(f"{label} must define at least one glob")
    if any(not isinstance(pattern, str) or not pattern or pattern.startswith("/") for pattern in globs):
        raise MapError(f"{label} has an invalid relative glob")


@lru_cache(maxsize=4096)
def _match_parts(path_parts: tuple[str, ...], pattern_parts: tuple[str, ...], pi: int = 0, gi: int = 0) -> bool:
    if gi == len(pattern_parts):
        return pi == len(path_parts)
    if pattern_parts[gi] == "**":
        return _match_parts(path_parts, pattern_parts, pi, gi + 1) or (
            pi < len(path_parts) and _match_parts(path_parts, pattern_parts, pi + 1, gi)
        )
    return pi < len(path_parts) and fnmatch.fnmatchcase(path_parts[pi], pattern_parts[gi]) and _match_parts(
        path_parts, pattern_parts, pi + 1, gi + 1
    )


def matches(path: str, pattern: str) -> bool:
    normalized = Path(path).as_posix()
    if normalized.startswith("/") or normalized == ".." or normalized.startswith("../"):
        return False
    return _match_parts(tuple(normalized.split("/")), tuple(pattern.split("/")))


def matches_any(path: str, globs: list[str]) -> bool:
    return any(matches(path, pattern) for pattern in globs)


def load_upstream_manifest(
    path: Path = UPSTREAM_CASES_PATH,
) -> UpstreamManifest:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise MapError(f"cannot read upstream case metadata {path}: {error}") from error
    if not isinstance(raw, dict) or set(raw) != {"pin", "abi_pin", "cases"}:
        raise MapError(
            "upstream case metadata must contain only pin, abi_pin, and cases"
        )
    pin = raw["pin"]
    abi_pin = raw["abi_pin"]
    if not isinstance(pin, str) or re.fullmatch(r"[0-9a-fA-F]{40}", pin) is None:
        raise MapError("upstream case metadata pin must be a full 40-character commit")
    if not isinstance(abi_pin, str) or re.fullmatch(r"[0-9a-fA-F]{40}", abi_pin) is None:
        raise MapError("upstream case metadata abi_pin must be a full 40-character SHA")
    if not isinstance(raw["cases"], list):
        raise MapError("upstream case metadata cases must be an array")

    required = {
        "id",
        "path",
        "family",
        "capabilities",
        "deadline_seconds",
        "gate_class",
        "eligibility",
        "reason",
        "family_paths",
    }
    cases: list[UpstreamCase] = []
    seen_ids: set[str] = set()
    seen_paths: set[str] = set()
    for index, entry in enumerate(raw["cases"], start=1):
        label = f"upstream case {index}"
        if not isinstance(entry, dict) or set(entry) - (required | {"sha256"}) or not required.issubset(entry):
            raise MapError(f"{label} has invalid fields")
        case_id = entry["id"]
        path_value = entry["path"]
        family = entry["family"]
        capabilities = entry["capabilities"]
        deadline = entry["deadline_seconds"]
        gate_class = entry["gate_class"]
        eligibility = entry["eligibility"]
        reason = entry["reason"]
        family_paths = entry["family_paths"]
        source_sha256 = entry.get("sha256")
        if source_sha256 is not None and (
            not isinstance(source_sha256, str)
            or re.fullmatch(r"[0-9a-fA-F]{64}", source_sha256) is None
        ):
            raise MapError(f"{label} sha256 must be a 64-character digest")
        if not isinstance(case_id, str) or re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", case_id) is None:
            raise MapError(f"{label} id must be a safe case basename")
        if case_id in seen_ids:
            raise MapError(f"duplicate upstream case id: {case_id}")
        if (
            not isinstance(path_value, str)
            or not path_value.startswith("e2e/")
            or not path_value.endswith(".ts")
            or "\\" in path_value
            or any(part in ("", ".", "..") for part in path_value.split("/"))
        ):
            raise MapError(f"{label} path must be a relative e2e/*.ts path")
        if path_value in seen_paths:
            raise MapError(f"duplicate upstream case path: {path_value}")
        if not isinstance(family, str) or not family.strip():
            raise MapError(f"{label} family must be a non-empty string")
        if not isinstance(capabilities, list) or any(
            not isinstance(value, str) or not value for value in capabilities
        ):
            raise MapError(f"{label} capabilities must be an array of non-empty strings")
        if type(deadline) is not int or deadline < 1:
            raise MapError(f"{label} deadline_seconds must be a positive integer")
        if gate_class not in ("gating", "non-gating"):
            raise MapError(f"{label} gate_class must be gating or non-gating")
        if eligibility not in ("adopted", "excluded"):
            raise MapError(f"{label} eligibility must be adopted or excluded")
        if eligibility == "excluded" and gate_class != "non-gating":
            raise MapError(f"{label} excluded cases must be non-gating")
        if not isinstance(reason, str) or (eligibility == "excluded" and not reason.strip()):
            raise MapError(f"{label} reason must explain each exclusion")
        if not isinstance(family_paths, list) or any(
            not isinstance(pattern, str)
            or not pattern
            or pattern.startswith("/")
            or "\\" in pattern
            for pattern in family_paths
        ):
            raise MapError(f"{label} family_paths must be relative glob strings")
        cases.append(
            UpstreamCase(
                id=case_id,
                path=path_value,
                family=family,
                capabilities=tuple(capabilities),
                deadline_seconds=deadline,
                gate_class=gate_class,
                eligibility=eligibility,
                reason=reason,
                family_paths=tuple(family_paths),
                sha256=source_sha256,
            )
        )
        seen_ids.add(case_id)
        seen_paths.add(path_value)
    if not any(case.eligibility == "adopted" for case in cases):
        raise MapError("upstream case metadata must include an adopted case")
    return UpstreamManifest(pin=pin, abi_pin=abi_pin, cases=tuple(cases))


def select_upstream_cases(
    paths: list[str], manifest: UpstreamManifest
) -> tuple[UpstreamCase, ...]:
    adopted = tuple(case for case in manifest.cases if case.eligibility == "adopted")
    if not adopted:
        return ()
    full_corpus = any(
        matches(path, UPSTREAM_CASES_RELATIVE_PATH)
        or matches_any(path, list(UPSTREAM_SHARED_PATH_GLOBS))
        for path in paths
    )
    if full_corpus:
        return adopted

    selected_ids: set[str] = set()
    selected_families: set[str] = set()
    for path in paths:
        for case in adopted:
            if matches(path, case.path):
                selected_ids.add(case.id)
            if matches_any(path, list(case.family_paths)):
                selected_families.add(case.family)
    return tuple(
        case
        for case in adopted
        if case.id in selected_ids or case.family in selected_families
    )


def resolve_upstream_cases(
    manifest: UpstreamManifest, case_ids: list[str]
) -> tuple[UpstreamCase, ...]:
    if not case_ids or any(not case_id for case_id in case_ids):
        raise MapError("UEP_CASES must contain one or more comma-separated case ids")
    if len(set(case_ids)) != len(case_ids):
        raise MapError("UEP_CASES contains duplicate case ids")
    cases_by_id = {case.id: case for case in manifest.cases}
    missing = [case_id for case_id in case_ids if case_id not in cases_by_id]
    if missing:
        raise MapError(f"unknown upstream case ids: {', '.join(missing)}")
    excluded = [
        case_id
        for case_id in case_ids
        if cases_by_id[case_id].eligibility != "adopted"
    ]
    if excluded:
        raise MapError(f"UEP_CASES cannot select excluded cases: {', '.join(excluded)}")
    return tuple(cases_by_id[case_id] for case_id in case_ids)


def _is_exact_test_source_cover(path: str, config: dict[str, Any]) -> bool:
    return any(
        pattern.endswith(".rs")
        and "/tests/" in f"/{pattern}"
        and not any(character in pattern for character in "*?[]")
        and matches(path, pattern)
        for row in config["cover"]
        for pattern in row["globs"]
    )


def make_plan(
    paths: list[str],
    config: dict[str, Any],
    upstream_manifest: UpstreamManifest | None = None,
) -> Plan:
    unique_paths = sorted(set(paths))
    live_globs = config["live"]["globs"]
    excluded_globs = config["not_live"]["globs"]
    live_exceptions = config["not_live"].get("exceptions", [])
    live_paths: list[str] = []
    not_live: list[str] = []
    unclassified: list[str] = []
    for path in unique_paths:
        covered = any(matches_any(path, row["globs"]) for row in config["cover"])
        exact_test_source = _is_exact_test_source_cover(path, config)
        excluded = matches_any(path, excluded_globs) and not matches_any(
            path, live_exceptions
        )
        is_live = matches_any(path, live_globs)
        if exact_test_source:
            live_paths.append(path)
        elif excluded:
            not_live.append(path)
        elif covered or is_live:
            live_paths.append(path)
        else:
            unclassified.append(path)

    selected_cells: dict[str, Cell] = {}
    uncovered: list[str] = []
    for path in live_paths:
        rows = [row for row in config["cover"] if matches_any(path, row["globs"])]
        if not rows:
            uncovered.append(path)
            continue
        for row in rows:
            for cell_spec in row["cells"]:
                cell = _cell_fields(cell_spec, "cover row")
                previous = selected_cells.get(cell.command)
                if previous is None or cell.name < previous.name:
                    selected_cells[cell.command] = cell

    upstream_cases = (
        select_upstream_cases(unique_paths, upstream_manifest)
        if upstream_manifest is not None
        else ()
    )
    upstream_runner: Cell | None = None
    if upstream_cases:
        for index, row in enumerate(config["cover"]):
            for cell_spec in row["cells"]:
                candidate = _cell_fields(cell_spec, f"cover row {index + 1}")
                if candidate.name == UPSTREAM_RUNNER_CELL:
                    upstream_runner = candidate
                    break
            if upstream_runner is not None:
                break
        if upstream_runner is None:
            raise MapError(
                f"map.toml must define the {UPSTREAM_RUNNER_CELL!r} cell"
            )
        selected_cells[upstream_runner.command] = upstream_runner

    ordered_cells = tuple(sorted(selected_cells.values(), key=lambda cell: cell.name))
    return Plan(
        ordered_cells,
        tuple(uncovered),
        tuple(unclassified),
        tuple(not_live),
        upstream_cases=upstream_cases,
        upstream_runner=upstream_runner,
    )


def _git_output(repo: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        cwd=repo,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        detail = result.stderr.strip() or f"git exited {result.returncode}"
        raise MapError(f"git {' '.join(args)} failed: {detail}")
    return result.stdout


def _gitlink_commit(repo: Path, revision: str) -> str | None:
    output = _git_output(repo, "ls-tree", "-z", revision, "--", CLIENT_SUBMODULE_PATH)
    for entry in output.split("\0"):
        if not entry:
            continue
        metadata, path = entry.split("\t", 1)
        mode, kind, oid = metadata.split()
        if path == CLIENT_SUBMODULE_PATH and mode == "160000" and kind == "commit":
            return oid
    return None


def _submodule_commit_paths(repo: Path, base: str, head: str) -> list[str]:
    old = _gitlink_commit(repo, base)
    new = _gitlink_commit(repo, head)
    if old is None and new is None:
        return []

    submodule = (repo / CLIENT_SUBMODULE_PATH).resolve()
    if not submodule.is_dir() or not (submodule / ".git").exists():
        raise MapError(
            f"client submodule is not initialized; run: "
            f"git submodule update --init {CLIENT_SUBMODULE_PATH}"
        )
    for oid in (old, new):
        if oid is None:
            continue
        result = subprocess.run(
            ["git", "-C", str(submodule), "cat-file", "-e", f"{oid}^{{commit}}"],
            cwd=repo,
            check=False,
            capture_output=True,
            text=True,
        )
        if result.returncode:
            raise MapError(
                f"client submodule commit {oid} is missing locally; fetch it with: "
                f"git -C {CLIENT_SUBMODULE_PATH} fetch origin {oid}"
            )

    if old is not None and new is not None:
        if old == new:
            return []
        changed = _git_output(
            repo,
            "-C",
            str(submodule),
            "diff",
            "--name-only",
            "--no-renames",
            old,
            new,
        )
    else:
        changed = _git_output(
            repo,
            "-C",
            str(submodule),
            "ls-tree",
            "-r",
            "--name-only",
            old or new or "",
        )
    return [
        f"{CLIENT_SUBMODULE_PATH}/{path}"
        for path in changed.splitlines()
        if path
    ]


def diff_paths(diff_range: str, repo: Path = ROOT) -> list[str]:
    if diff_range.count("..") != 1 or diff_range.startswith("..") or diff_range.endswith("..") or "..." in diff_range:
        raise MapError("--diff needs one BASE..HEAD range")
    result = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", diff_range],
        cwd=repo,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        detail = result.stderr.strip() or f"git diff exited {result.returncode}"
        raise MapError(detail)
    base, head = diff_range.split("..")
    paths: list[str] = []
    for path in result.stdout.splitlines():
        paths.append(path)
        if path == CLIENT_SUBMODULE_PATH:
            paths.extend(_submodule_commit_paths(repo, base, head))
    return list(dict.fromkeys(paths))


def format_plan(plan: Plan) -> str:
    native_cells = tuple(
        cell for cell in plan.cells if cell.name != UPSTREAM_RUNNER_CELL
    )
    lines = [f"Required native cells ({len(native_cells)}; run each 3 times):"]
    if native_cells:
        lines.extend(
            line
            for cell in native_cells
            for line in (
                f"- {cell.name}",
                f"  Command: `{cell.command}`",
                f"  Test selector: `{cell.selector}`",
            )
        )
    else:
        lines.append("- None")
    lines.append(f"Adopted upstream cases ({len(plan.upstream_cases)}):")
    lines.extend(
        f"- {case.id} [{case.family}; {case.gate_class}]"
        for case in plan.upstream_cases
    )
    if not plan.upstream_cases:
        lines.append("- None")
    if plan.upstream_runner is not None:
        runner = plan.upstream_runner
        lines.extend(
            (
                f"Upstream runner (one grouped invocation): {runner.name}",
                f"  Command: `{runner.command}`",
                f"  Test selector: `{runner.selector}`",
            )
        )
    lines.append(f"Changed live paths without a covering cell ({len(plan.uncovered)}):")
    lines.extend(f"- {path}" for path in plan.uncovered)
    if not plan.uncovered:
        lines.append("- None")
    lines.append(f"Unclassified paths ({len(plan.unclassified)}):")
    lines.extend(f"- {path}" for path in plan.unclassified)
    if not plan.unclassified:
        lines.append("- None")
    lines.append(f"Not-live paths ignored: {len(plan.not_live)}")
    return "\n".join(lines)








def main(argv: list[str] | None = None) -> int:
    raw = list(argv) if argv is not None else sys.argv[1:]
    if raw and raw[0] == "run":
        try:
            import run_cells
        except ModuleNotFoundError:
            sys.path.insert(0, str(Path(__file__).resolve().parent))
            import run_cells
        return run_cells.main(raw[1:])
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--diff", metavar="BASE..HEAD")
    group.add_argument("--verify-cells", action="store_true")
    args = parser.parse_args(argv)
    if args.verify_cells:
        try:
            return verify_cells(load_map())
        except (MapError, OSError) as error:
            print(f"live-map: {error}", file=sys.stderr)
            return 2
    try:
        config = load_map()
        manifest = load_upstream_manifest()
        paths = diff_paths(args.diff)
        plan = make_plan(paths, config, manifest)
    except (MapError, OSError) as error:
        print(f"live-map: {error}", file=sys.stderr)
        return 2
    print(format_plan(plan))
    return 1 if plan.uncovered or plan.unclassified else 0


if __name__ == "__main__":
    raise SystemExit(main())
