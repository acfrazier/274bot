"""Compiler-resolved Clippy probes for the nav deny list."""

from __future__ import annotations

import bisect
import json
import os
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Any

from .collector import SeedCollector
from .config_gen import config_text
from .rustdoc import (
    InventoryError,
    Rustdoc,
    cargo_target_directory,
    run,
    rustdoc_json,
)
from .spec import (
    EXTERNAL_FACADE_SOURCE,
    PROBE_LINTS,
    PROBE_MANIFEST,
    PROBE_SOURCE,
    RUSTDOC_FEATURES,
    ROOT,
    ROOT_MANIFEST,
    SEEDS,
)


def probe_expectations() -> tuple[dict[str, str], set[str], set[str], dict[str, Any]]:
    manifest = json.loads(PROBE_MANIFEST.read_text(encoding="utf-8"))
    if manifest.get("schema") != 2:
        raise InventoryError("unsupported probe manifest schema")
    types = manifest["types"]
    methods = manifest["methods"]
    expected = {case: "clippy::disallowed_types" for case in types}
    expected.update({case: "clippy::disallowed_methods" for case in methods})
    passes = set(manifest["passes"])
    known_limits = set(manifest.get("known_limits", []))
    if len(expected) != len(types) + len(methods):
        raise InventoryError("probe IDs appear in more than one failing group")
    groups = (set(expected), passes, known_limits)
    if any(groups[left] & groups[right] for left in range(3) for right in range(left + 1, 3)):
        raise InventoryError("probe IDs appear in more than one outcome group")
    type_paths = manifest.get("type_paths")
    if not isinstance(type_paths, dict) or any(
        not isinstance(case, str) or not isinstance(path, str) or not path
        for case, path in type_paths.items()
    ):
        raise InventoryError("probe type_paths must map case IDs to nonempty Rust paths")
    if not set(type_paths) <= set(expected) | passes:
        raise InventoryError("probe type paths include an unlisted outcome")
    if not isinstance(manifest.get("fixture_seed_paths"), list):
        raise InventoryError("probe fixture_seed_paths must be a list")
    return expected, passes, known_limits, manifest


def probe_markers(source: str) -> tuple[dict[str, int], list[int]]:
    markers: dict[str, int] = {}
    rows: list[int] = []
    for line_number, line in enumerate(source.splitlines(), 1):
        marker = line.strip()
        if not marker.startswith("// probe: "):
            continue
        case = marker.removeprefix("// probe: ").strip()
        if not case or case in markers:
            raise InventoryError(f"empty or duplicate probe marker {case!r}")
        markers[case] = line_number
        rows.append(line_number)
    return markers, rows


def case_for_line(line: int, markers: dict[str, int], marker_rows: list[int]) -> str | None:
    index = bisect.bisect_right(marker_rows, line) - 1
    if index < 0:
        return None
    marker_line = marker_rows[index]
    for case, row in markers.items():
        if row == marker_line:
            return case
    return None


def consumer_diagnostic_locations(spans: Any):
    if not isinstance(spans, list):
        return
    for span in spans:
        if not isinstance(span, dict) or span.get("is_primary") is not True:
            continue
        location = span
        while isinstance(location.get("expansion"), dict):
            call_site = location["expansion"].get("span")
            if not isinstance(call_site, dict):
                break
            location = call_site
        filename = location.get("file_name")
        line = location.get("line_start")
        if isinstance(filename, str) and isinstance(line, int):
            yield filename, line



def build_probe_libraries() -> tuple[dict[str, Path], Path]:
    target_dir = cargo_target_directory()
    result = run(
        [
            "cargo",
            "build",
            "--manifest-path",
            str(ROOT_MANIFEST),
            "--package",
            "api",
            "--lib",
            "--message-format=json",
        ],
        cwd=ROOT,
    )
    if result.returncode != 0:
        raise InventoryError(f"cargo build for external Clippy probes failed:\n{result.stderr}")
    artifacts: dict[str, Path] = {}
    for line in result.stdout.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if message.get("reason") != "compiler-artifact":
            continue
        target = message.get("target", {})
        name = target.get("name")
        if name not in {"api", "client"} or "lib" not in target.get("kind", []):
            continue
        for filename in message.get("filenames", []):
            if filename.endswith(".rlib"):
                artifacts[name] = Path(filename)
    dependency_dir = target_dir / "debug" / "deps"
    for name in ("api", "client"):
        if name in artifacts:
            continue
        candidates = sorted(dependency_dir.glob(f"lib{name}-*.rlib"))
        if len(candidates) == 1:
            artifacts[name] = candidates[0]
        else:
            raise InventoryError(
                f"could not identify one {name} rlib for external Clippy probes "
                f"(found {len(candidates)})"
            )
    return artifacts, dependency_dir


def case_for_diagnostic_path(
    filename: str,
    line: int,
    *,
    source_path: Path,
    markers: dict[str, int],
    marker_rows: list[int],
) -> str | None:
    path = Path(filename)
    candidate = path.resolve() if path.is_absolute() else (source_path.parent / path).resolve()
    if candidate == source_path.resolve():
        return case_for_line(line, markers, marker_rows)
    return None


def probe_type_path(path: str) -> str:
    if path.startswith("nav_clippy_external_facade::"):
        return path
    return f"nav_clippy_external_facade::{path}"


def probe_source_with_type_cases(
    source: str, type_paths: dict[str, str]
) -> str:
    lines = source.rstrip().splitlines()
    for case, path in sorted(type_paths.items()):
        identifier = "".join(
            character.lower() if character.isalnum() else "_"
            for character in case
        )
        lines.extend(
            [
                "",
                f"// probe: {case}",
                f"pub use {probe_type_path(path).split('<', 1)[0]} as NavProbe{identifier.replace('_', '').title()};",
            ]
        )
    return "\n".join(lines) + "\n"


def rustdoc_probe_facade(
    output_dir: Path, libraries: dict[str, Path], dependency_dir: Path
) -> Rustdoc:
    rustdoc = shutil.which("rustdoc")
    if rustdoc is None:
        raise InventoryError("rustdoc must be available on PATH for external probes")
    output_dir.mkdir()
    env = os.environ.copy()
    env["RUSTC_BOOTSTRAP"] = "1"
    result = run(
        [
            rustdoc,
            str(EXTERNAL_FACADE_SOURCE),
            "--crate-name",
            "nav_clippy_external_facade",
            "--edition",
            "2021",
            "--output-format",
            "json",
            "-Z",
            "unstable-options",
            "--document-private-items",
            "--out-dir",
            str(output_dir),
            "-L",
            f"dependency={dependency_dir}",
            "--extern",
            f"api={libraries['api']}",
            "--extern",
            f"client={libraries['client']}",
        ],
        cwd=EXTERNAL_FACADE_SOURCE.parent,
        env=env,
    )
    if result.returncode != 0:
        raise InventoryError(
            "rustdoc could not generate the external facade fixture inventory:\n"
            f"{result.stderr}"
        )
    json_path = output_dir / "nav_clippy_external_facade.json"
    if not json_path.is_file():
        raise InventoryError(f"rustdoc did not create {json_path}")
    return Rustdoc("nav_clippy_external_facade", json_path)


def collect_probe_inventory(
    docs: dict[str, Rustdoc], fixture_seed_paths: list[str]
) -> tuple[dict[str, Any], SeedCollector]:
    collector = SeedCollector(docs, tuple(fixture_seed_paths))
    seeds = [seed for crate_seeds in SEEDS.values() for seed in crate_seeds]
    seeds.extend(fixture_seed_paths)
    for seed in seeds:
        collector.collect_seed(seed)
    collector.collect_public_type_aliases()
    collector.collect_public_value_declarations()
    collector.collect_external_aliases()
    items = sorted(
        collector.records.values(),
        key=lambda item: (item["path"], item["kind"], item["rustdoc_kind"]),
    )
    clippy_paths = {
        name: sorted({item["path"] for item in items if item["lint"] == name[:-1]})
        for name in ("types", "methods", "macros")
    }
    inventory = {
        "clippy_paths": clippy_paths,
        "public_items": items,
        "value_items": [item for item in items if item["kind"] == "value"],
        "unlinted_value_items": collector.unlinted_value_items(),
    }
    return inventory, collector


def _validate_probe_inventory(
    inventory: dict[str, Any],
    manifest: dict[str, Any],
    type_paths: dict[str, str],
    expected: dict[str, str],
) -> None:
    denied_types = set(inventory["clippy_paths"]["types"])
    required_paths = set(manifest["required_generated_alias_paths"])
    for case, path in type_paths.items():
        if expected.get(case) != "clippy::disallowed_types":
            continue
        required_paths.add(probe_type_path(path).split("<", 1)[0])
    missing_paths = sorted(required_paths - denied_types)
    if missing_paths:
        raise InventoryError(
            "external Rustdoc inventory omitted required denied type paths: "
            f"{missing_paths}"
        )
    value_paths = {item["path"] for item in inventory["value_items"]}
    missing_values = sorted(set(manifest["required_seed_value_items"]) - value_paths)
    if missing_values:
        raise InventoryError(
            f"external Rustdoc inventory omitted seeded values: {missing_values}"
        )
    unlinted_paths = {item["path"] for item in inventory["unlinted_value_items"]}
    missing_typed = sorted(
        set(manifest["required_unlinted_typed_values"]) - unlinted_paths
    )
    if missing_typed:
        raise InventoryError(
            "external Rustdoc inventory omitted typed value declarations: "
            f"{missing_typed}"
        )


def _require_probe_tools() -> tuple[str, str]:
    rustc = shutil.which("rustc")
    clippy_driver = shutil.which("clippy-driver")
    if rustc is None or clippy_driver is None:
        raise InventoryError(
            "rustc and clippy-driver must both be available on PATH"
        )
    return rustc, clippy_driver


def _compile_probe_facade(
    fixture_dir: Path, rustc: str, libraries: dict[str, Path], dependency_dir: Path
) -> Path:
    facade_dir = fixture_dir / "facade"
    facade_dir.mkdir()
    facade_result = run(
        [
            rustc,
            "--crate-name",
            "nav_clippy_external_facade",
            "--crate-type",
            "rlib",
            "--edition",
            "2021",
            str(EXTERNAL_FACADE_SOURCE),
            "--out-dir",
            str(facade_dir),
            "-L",
            f"dependency={dependency_dir}",
            "--extern",
            f"api={libraries['api']}",
            "--extern",
            f"client={libraries['client']}",
        ],
        cwd=fixture_dir,
    )
    if facade_result.returncode != 0:
        raise InventoryError(
            "rustc could not compile the unlinted external facade fixture:\n"
            f"{facade_result.stderr}"
        )
    return facade_dir / "libnav_clippy_external_facade.rlib"


def _run_clippy_probe(
    fixture_dir: Path,
    clippy_driver: str,
    target_name: str,
    libraries: dict[str, Path],
    dependency_dir: Path,
    facade_rlib: Path,
) -> Any:
    source_path = fixture_dir / "consumer.rs"
    output_dir = fixture_dir / "consumer"
    output_dir.mkdir()
    return run(
        [
            clippy_driver,
            "--crate-name",
            target_name,
            "--crate-type",
            "lib",
            "--edition",
            "2021",
            str(source_path),
            "--emit=metadata",
            "--out-dir",
            str(output_dir),
            "--error-format=json",
            "-D",
            "warnings",
            "-A",
            "dead_code",
            "--cfg",
            "test",
            "-L",
            f"dependency={dependency_dir}",
            "--extern",
            f"api={libraries['api']}",
            "--extern",
            f"client={libraries['client']}",
            "--extern",
            f"nav_clippy_external_facade={facade_rlib}",
        ],
        cwd=fixture_dir,
    )


def _diagnostic_from_message(message: dict[str, Any]) -> dict[str, Any] | None:
    if message.get("reason") == "compiler-message":
        return message.get("message", {})
    if message.get("$message_type") == "diagnostic":
        return message
    return None


def _unexpected_diagnostic(
    code: Any, diagnostic: dict[str, Any], unexpected: list[str]
) -> None:
    if (
        code is None
        and not diagnostic.get("spans")
        and diagnostic.get("message", "").startswith("aborting due to ")
    ):
        return
    if diagnostic.get("level") == "error":
        unexpected.append(diagnostic.get("message", "compiler error without a code"))


def _diagnostic_case_ids(
    diagnostic: dict[str, Any],
    source_path: Path,
    markers: dict[str, int],
    marker_rows: list[int],
) -> set[str]:
    case_ids: set[str] = set()
    for filename, line_number in consumer_diagnostic_locations(
        diagnostic.get("spans", [])
    ):
        case = case_for_diagnostic_path(
            filename,
            line_number,
            source_path=source_path,
            markers=markers,
            marker_rows=marker_rows,
        )
        if case is not None:
            case_ids.add(case)
    return case_ids


def _parse_probe_diagnostics(
    result: Any,
    source_path: Path,
    markers: dict[str, int],
    marker_rows: list[int],
) -> tuple[dict[str, set[str]], list[str]]:
    actual: dict[str, set[str]] = {}
    unexpected: list[str] = []
    for line in (*result.stdout.splitlines(), *result.stderr.splitlines()):
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        diagnostic = _diagnostic_from_message(message)
        if diagnostic is None:
            continue
        code = (diagnostic.get("code") or {}).get("code")
        if code not in PROBE_LINTS:
            _unexpected_diagnostic(code, diagnostic, unexpected)
            continue
        case_ids = _diagnostic_case_ids(diagnostic, source_path, markers, marker_rows)
        if not case_ids:
            unexpected.append(
                f"unmapped {code} diagnostic: {diagnostic.get('message', '')}"
            )
            continue
        for case in case_ids:
            actual.setdefault(case, set()).add(code)
    return actual, unexpected


def _report_control_group(
    cases: dict[str, str], actual: dict[str, set[str]], fail_label: str, ok_label: str
) -> bool:
    okay = True
    for case in sorted(cases):
        if case in actual:
            print(f"FAIL {case}: {fail_label} {sorted(actual[case])}")
            okay = False
        else:
            print(f"{ok_label} {case}: no action-deny lint")
    return okay


def _report_probe_results(
    expected: dict[str, str],
    passes: set[str],
    known_limits: set[str],
    actual: dict[str, set[str]],
    unexpected: list[str],
    result: Any,
) -> bool:
    okay = True
    for case, lint in sorted(expected.items()):
        if lint not in actual.get(case, set()):
            print(
                f"FAIL {case}: expected {lint}; "
                f"saw {sorted(actual.get(case, set()))}"
            )
            okay = False
        else:
            print(f"PASS {case}: {lint} at the external consumer")
    okay &= _report_control_group(passes, actual, "control raised", "PASS")
    okay &= _report_control_group(
        known_limits, actual, "documented limitation unexpectedly raised", "LIMIT"
    )
    outcome_ids = set(expected) | passes | known_limits
    for case in sorted(set(actual) - outcome_ids):
        print(f"FAIL {case}: unexpected action-deny lint {sorted(actual[case])}")
        okay = False
    if unexpected:
        print("Unexpected compiler diagnostics:", file=sys.stderr)
        for diagnostic in unexpected:
            print(f"- {diagnostic}", file=sys.stderr)
        okay = False
    if result.returncode == 0 and expected:
        print(
            "External Clippy probe succeeded without the required denials.",
            file=sys.stderr,
        )
        okay = False
    if result.returncode != 0 and not actual:
        print(
            "External Clippy probe failed without expected lint diagnostics:\n"
            f"{result.stderr}",
            file=sys.stderr,
        )
        okay = False
    if okay:
        print(
            f"nav Clippy probes passed: {len(expected)} denied forms, "
            f"{len(passes)} controls and {len(known_limits)} documented limits."
        )
    return okay


def run_probes() -> bool:
    expected, passes, known_limits, manifest = probe_expectations()
    type_paths = manifest["type_paths"]
    source = PROBE_SOURCE.read_text(encoding="utf-8")
    consumer_source = probe_source_with_type_cases(source, type_paths)
    markers, marker_rows = probe_markers(consumer_source)
    outcome_ids = set(expected) | passes | known_limits
    if set(markers) != outcome_ids:
        print(
            f"probe marker mismatch. Missing: {sorted(outcome_ids - set(markers))}. "
            f"Unlisted: {sorted(set(markers) - outcome_ids)}.",
            file=sys.stderr,
        )
        return False
    target_dir = cargo_target_directory()
    probe_root = target_dir / "nav-clippy-probes"
    probe_root.mkdir(parents=True, exist_ok=True)
    target_name = f"nav_clippy_probes_{os.getpid()}"
    fixture_dir = Path(tempfile.mkdtemp(prefix=f"{target_name}_", dir=probe_root))
    try:
        return _run_probe_session(
            fixture_dir,
            target_name,
            consumer_source,
            target_dir,
            expected,
            passes,
            known_limits=known_limits,
            manifest=manifest,
            markers=markers,
            marker_rows=marker_rows,
            type_paths=type_paths,
        )
    finally:
        shutil.rmtree(fixture_dir)


def _run_probe_session(
    fixture_dir: Path,
    target_name: str,
    consumer_source: str,
    target_dir: Path,
    expected: dict[str, str],
    passes: set[str],
    *,
    known_limits: set[str],
    manifest: dict[str, Any],
    markers: dict[str, int],
    marker_rows: list[int],
    type_paths: dict[str, str],
) -> bool:
    source_path = fixture_dir / "consumer.rs"
    source_path.write_text(consumer_source, encoding="utf-8")
    docs: dict[str, Rustdoc] = {}
    for package_name, features in RUSTDOC_FEATURES.items():
        crate_name, json_path = rustdoc_json(package_name, target_dir, features)
        docs[crate_name] = Rustdoc(crate_name, json_path)
    # Cargo rustdoc can rebuild proc-macro dependencies in place. Capture
    # linkable artifacts only after those invocations finish.
    libraries, dependency_dir = build_probe_libraries()
    facade_doc = rustdoc_probe_facade(fixture_dir / "rustdoc", libraries, dependency_dir)
    docs[facade_doc.crate_name] = facade_doc
    inventory, _collector = collect_probe_inventory(docs, manifest["fixture_seed_paths"])
    _validate_probe_inventory(inventory, manifest, type_paths, expected)
    (fixture_dir / "clippy.toml").write_text(config_text(inventory), encoding="utf-8")
    rustc, clippy_driver = _require_probe_tools()
    facade_rlib = _compile_probe_facade(fixture_dir, rustc, libraries, dependency_dir)
    result = _run_clippy_probe(
        fixture_dir, clippy_driver, target_name, libraries, dependency_dir, facade_rlib
    )
    actual, unexpected = _parse_probe_diagnostics(result, source_path, markers, marker_rows)
    return _report_probe_results(
        expected, passes, known_limits, actual, unexpected, result
    )
