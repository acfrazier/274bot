#!/usr/bin/env python3
"""Repository policy guards run by `xtask ci`.

Each guard replaces a written rule with a check that fails the build. Uses only
Python 3.11+ stdlib (`tomllib`, `unittest`).

    python3 -B tools/ci/policy_guards.py branch-names
    python3 -B tools/ci/policy_guards.py versions
    python3 -B tools/ci/policy_guards.py known-failures
    python3 -B tools/ci/policy_guards.py gitignore-hygiene
    python3 -B tools/ci/policy_guards.py no-anyhow
    python3 -B tools/ci/policy_guards.py js-thinness [--update]
    python3 -B tools/ci/policy_guards.py script-js-rust-ratchet [--update]
    python3 -B tools/ci/policy_guards.py secrets-scan
    python3 -B tools/ci/policy_guards.py --self-test

Every guard accepts `--root DIR` (default: the repository holding this file)
and exits 0 when it passes, 1 when it finds a problem, 2 on a setup error.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import unittest
from pathlib import Path

if sys.version_info < (3, 11):
    sys.stderr.write(
        f"policy_guards.py requires Python 3.11+ (found {sys.version.split()[0]})\n"
    )
    raise SystemExit(2)

import tomllib

DEFAULT_ROOT = Path(__file__).resolve().parents[2]

# ---------------------------------------------------------------- branch-names

BANNED_BRANCH_PREFIXES = (
    "codex-",
    "claude-",
    "cursor-",
    "grok-",
    "openai-",
    "anthropic-",
    "gemini-",
    "qwen-",
)
RELEASE_BRANCH_RE = re.compile(r"^release/0\.[0-9]+\.[0-9]+$")


def check_branch_name(name: str) -> list[str]:
    problems = []
    for part in name.split("/"):
        for prefix in BANNED_BRANCH_PREFIXES:
            if part.startswith(prefix):
                problems.append(
                    f"branch `{name}` starts a name with the tool or vendor prefix `{prefix}`; "
                    "name branches for the work, not the tool"
                )
    if name.startswith("release/") and not RELEASE_BRANCH_RE.match(name):
        problems.append(f"release branch `{name}` must match release/0.<minor>.<patch>")
    return problems


def current_branch(root: Path, environ: dict[str, str]) -> str | None:
    """The branch under check, or None for a detached HEAD.

    Hosted CI checks out a commit, so on a push the ref name comes from the
    environment. A pull request runs on a merge ref and is not checked.
    """
    if environ.get("GITHUB_ACTIONS") == "true":
        if environ.get("GITHUB_EVENT_NAME") == "pull_request":
            return None
        if environ.get("GITHUB_REF_TYPE") == "branch":
            return environ.get("GITHUB_REF_NAME") or None
        return None
    result = subprocess.run(
        ["git", "-C", str(root), "symbolic-ref", "--short", "-q", "HEAD"],
        capture_output=True,
        text=True,
    )
    name = result.stdout.strip()
    return name if result.returncode == 0 and name else None


# -------------------------------------------------------------------- versions

VERSION_RE = re.compile(r"^0\.[0-9]+\.[0-9]+$")


def load_toml(path: Path) -> dict:
    try:
        return tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise SetupError(f"cannot read {path}: {error}") from error


class SetupError(Exception):
    """A condition the guard cannot evaluate."""


def crate_manifests(root: Path) -> list[Path]:
    return sorted((root / "crates").glob("*/Cargo.toml"))


def check_versions(root: Path) -> list[str]:
    problems = []
    workspace = load_toml(root / "Cargo.toml")
    version = workspace.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str):
        return ["Cargo.toml: [workspace.package].version is missing"]
    if not VERSION_RE.match(version):
        problems.append(f"Cargo.toml: workspace version `{version}` must match 0.<minor>.<patch>")
    for manifest in crate_manifests(root):
        rel = manifest.relative_to(root).as_posix()
        entry = load_toml(manifest).get("package", {}).get("version")
        if isinstance(entry, dict) and entry.get("workspace") is True:
            continue
        if not isinstance(entry, str):
            problems.append(f"{rel}: package.version is missing; use `version.workspace = true`")
        elif not VERSION_RE.match(entry):
            problems.append(f"{rel}: version `{entry}` must match 0.<minor>.<patch>")
        elif entry != version:
            problems.append(f"{rel}: version `{entry}` differs from the workspace version `{version}`")
    return problems


# --------------------------------------------------------------- known-failures

KNOWN_FAILURES_REL = "tools/ci/known-failures.toml"
KNOWN_FAILURE_FIELDS = ("id", "platform", "lane", "test", "reason")
KNOWN_FAILURE_PLATFORMS = ("linux", "macos", "windows")
KNOWN_FAILURE_ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]*$")


def workflow_lanes(root: Path) -> set[str]:
    text = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    return set(re.findall(r"^\s*- lane: (\S+)\s*$", text, re.MULTILINE))


def _failure_entry_problems(position: int, entry, lanes: set[str], seen: set[str]) -> list[str]:
    """Validate one [[failure]] table; `seen` accumulates ids across entries."""
    where = f"{KNOWN_FAILURES_REL}: failure #{position}"
    if not isinstance(entry, dict):
        return [f"{where}: must be a table"]
    problems: list[str] = []
    for field in KNOWN_FAILURE_FIELDS:
        value = entry.get(field)
        if not isinstance(value, str) or not value.strip():
            problems.append(f"{where}: `{field}` must be a non-empty string")
    for field in sorted(set(entry) - set(KNOWN_FAILURE_FIELDS)):
        problems.append(f"{where}: unknown field `{field}`")
    ident = entry.get("id")
    if isinstance(ident, str):
        if not KNOWN_FAILURE_ID_RE.match(ident):
            problems.append(f"{where}: id `{ident}` must be lowercase words joined by `-`")
        if ident in seen:
            problems.append(f"{where}: duplicate id `{ident}`")
        seen.add(ident)
    platform = entry.get("platform")
    if isinstance(platform, str) and platform not in KNOWN_FAILURE_PLATFORMS:
        problems.append(f"{where}: platform `{platform}` must be one of {', '.join(KNOWN_FAILURE_PLATFORMS)}")
    lane = entry.get("lane")
    if isinstance(lane, str) and lane not in lanes:
        problems.append(f"{where}: lane `{lane}` is not a lane of the CI test matrix")
    return problems


def check_known_failures(root: Path, lanes: set[str]) -> list[str]:
    path = root / KNOWN_FAILURES_REL
    data = load_toml(path)
    entries = data.get("failure")
    if not isinstance(entries, list) or not entries:
        return [f"{KNOWN_FAILURES_REL}: needs at least one [[failure]] table"]
    problems = []
    seen: set[str] = set()
    for position, entry in enumerate(entries, start=1):
        problems.extend(_failure_entry_problems(position, entry, lanes, seen))
    return problems


# ------------------------------------------------------------ gitignore-hygiene

REQUIRED_GITIGNORE = (
    "target/",
    ".DS_Store",
    "AGENTS.md",
    ".omp/",
    "docs/superpowers/",
    "STATE.md",
    "execution.md",
    "*.vault",
    "crates/api/data/game-data/",
)


def gitignore_key(line: str) -> str:
    return line.strip().strip("/")


def check_gitignore(root: Path) -> list[str]:
    path = root / ".gitignore"
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise SetupError(f"cannot read {path}: {error}") from error
    present = {gitignore_key(line) for line in lines if line.strip() and not line.lstrip().startswith("#")}
    return [
        f".gitignore: required entry `{entry}` is missing"
        for entry in REQUIRED_GITIGNORE
        if gitignore_key(entry) not in present
    ]


# -------------------------------------------------------------------- no-anyhow


def dependency_tables(manifest: dict) -> list[tuple[str, dict]]:
    tables = [("dependencies", manifest.get("dependencies", {}))]
    for target, body in manifest.get("target", {}).items():
        tables.append((f"target.{target}.dependencies", body.get("dependencies", {})))
    return tables


def _anyhow_in_table(rel: str, label: str, table: dict) -> list[str]:
    problems = []
    for name, spec in table.items():
        package = spec.get("package") if isinstance(spec, dict) else None
        if name == "anyhow" or package == "anyhow":
            problems.append(f"{rel}: [{label}] declares anyhow; library errors use thiserror enums")
    return problems


def check_no_anyhow(root: Path) -> list[str]:
    problems = []
    for manifest_path in crate_manifests(root):
        rel = manifest_path.relative_to(root).as_posix()
        for label, table in dependency_tables(load_toml(manifest_path)):
            problems.extend(_anyhow_in_table(rel, label, table))
    return problems


# ------------------------------------------------------------------ js-thinness

JS_THIN_BASELINE_REL = "tools/architecture/js-thinness-baseline.json"
JS_SHIM_REL = "crates/script-js/src/shim"
FORBIDDEN_JS_APIS = (
    (re.compile(r"(?<![\w$])fetch\s*\("), "fetch("),
    (re.compile(r"(?<![\w$])XMLHttpRequest(?![\w$])"), "XMLHttpRequest"),
    (re.compile(r"(?<![\w$])require\s*\("), "require("),
    (re.compile(r"(?<![\w$])eval\s*\("), "eval("),
)


def shim_files(root: Path) -> list[Path]:
    return sorted((root / JS_SHIM_REL).rglob("*.js"))


def measure_shim(root: Path) -> tuple[int, int]:
    files = shim_files(root)
    return len(files), sum(path.stat().st_size for path in files)


def _forbidden_in_line(rel: str, number: int, line: str) -> list[str]:
    problems = []
    for pattern, label in FORBIDDEN_JS_APIS:
        if pattern.search(line):
            problems.append(f"{rel}:{number}: forbidden API `{label}` in the JS shim")
    return problems


def _forbidden_api_problems(root: Path) -> list[str]:
    problems: list[str] = []
    for path in shim_files(root):
        rel = path.relative_to(root).as_posix()
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        for number, line in enumerate(lines, start=1):
            problems.extend(_forbidden_in_line(rel, number, line))
    return problems


def check_js_thinness(root: Path) -> tuple[list[str], list[str]]:
    """Return (problems, notes)."""
    problems: list[str] = []
    notes: list[str] = []
    baseline_path = root / JS_THIN_BASELINE_REL
    try:
        baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
        allowed = baseline["total_bytes"]
        if not isinstance(allowed, int) or isinstance(allowed, bool) or allowed < 0:
            raise ValueError("total_bytes must be a non-negative integer")
    except (OSError, ValueError, KeyError) as error:
        raise SetupError(f"cannot read {JS_THIN_BASELINE_REL}: {error}") from error
    count, total = measure_shim(root)
    headroom = allowed - total
    notes.append(f"js-thinness: {count} shim files, {total} bytes, baseline {allowed}, headroom {headroom}")
    if headroom < 0:
        problems.append(
            f"{JS_SHIM_REL}: {total} bytes exceeds the baseline of {allowed} by {-headroom}; "
            "move logic into Rust instead of growing the JS shim"
        )
    elif headroom > 0:
        notes.append(
            f"js-thinness: the shim shrank; lower the baseline with "
            "`python3 -B tools/ci/policy_guards.py js-thinness --update`"
        )
    problems.extend(_forbidden_api_problems(root))
    return problems, notes


def update_js_thinness(root: Path) -> list[str]:
    baseline_path = root / JS_THIN_BASELINE_REL
    count, total = measure_shim(root)
    try:
        previous = json.loads(baseline_path.read_text(encoding="utf-8"))["total_bytes"]
    except (OSError, ValueError, KeyError):
        previous = None
    if previous is not None and total > previous:
        return [
            f"refusing to raise the baseline from {previous} to {total}; "
            "the ratchet only moves down. Edit the file by hand if growth is approved."
        ]
    baseline_path.write_text(
        json.dumps({"scope": f"{JS_SHIM_REL}/**/*.js", "files": count, "total_bytes": total}, indent=2) + "\n",
        encoding="utf-8",
    )
    return []


# ---------------------------------------------------------- script-js-rust-ratchet

SCRIPT_JS_RUST_BASELINE_REL = "tools/architecture/script-js-rust-baseline.json"
SCRIPT_JS_PLUMBING_ENTRIES = frozenset({
    "lib.rs",
    "surface.rs",
    "js_engine",
    "library",
    "materialize",
    "runtime",
    "shim",
    "surface",
    "tooling",
    "wire",
})
SCRIPT_JS_GAMEPLAY_REL = "crates/script-js/src"
# Matches `impl Family for Name`, generic (including nested `<>`), path-qualified, and multiline forms.
_LINE_COMMENT_RE = re.compile(r"//[^\n]*")
_BLOCK_COMMENT_RE = re.compile(r"/\*.*?\*/", re.DOTALL)
_GENERICS_RE = r"(?:<(?:[^<>]|<(?:[^<>]|<[^<>]*>)*>)*>)?"
_RUST_PATH_RE = r"(?:::\s*)?(?:(?:r#)?[A-Za-z0-9_]+\s*::\s*)*"
FAMILY_IMPL_RE = re.compile(
    rf"\bimpl\s*{_GENERICS_RE}\s+{_RUST_PATH_RE}Family\s+for\s+"
    rf"{_RUST_PATH_RE}(?:r#)?([A-Za-z0-9_]+)\s*{_GENERICS_RE}(?:\s+where\b[^{{;]*)?\s*[{{;]"
)


def _strip_rust_comments(text: str) -> str:
    return _LINE_COMMENT_RE.sub("", _BLOCK_COMMENT_RE.sub(" ", text))


def script_js_gameplay_files(root: Path) -> list[Path]:
    base = root / SCRIPT_JS_GAMEPLAY_REL
    if not base.is_dir():
        return []
    files: list[Path] = []
    for path in base.rglob("*.rs"):
        rel_parts = path.relative_to(base).parts
        if rel_parts and rel_parts[0] not in SCRIPT_JS_PLUMBING_ENTRIES:
            files.append(path)
    return sorted(files)


def measure_script_js_rust(root: Path) -> tuple[int, int]:
    files = script_js_gameplay_files(root)
    return len(files), sum(path.stat().st_size for path in files)


def script_js_family_impls(root: Path) -> list[str]:
    """Sorted unique `impl Family for <Type>` names found across all of script-js."""
    base = root / SCRIPT_JS_GAMEPLAY_REL
    names: set[str] = set()
    for path in base.rglob("*.rs"):
        source = _strip_rust_comments(path.read_text(encoding="utf-8", errors="replace"))
        for match in FAMILY_IMPL_RE.finditer(source):
            names.add(match.group(1))
    return sorted(names)


def load_script_js_rust_baseline(root: Path) -> dict:
    path = root / SCRIPT_JS_RUST_BASELINE_REL
    try:
        baseline = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise SetupError(f"cannot read {SCRIPT_JS_RUST_BASELINE_REL}: {error}") from error
    if not isinstance(baseline, dict):
        raise SetupError(f"{SCRIPT_JS_RUST_BASELINE_REL}: expected a JSON object")
    for key in ("files", "total_bytes"):
        value = baseline.get(key)
        if not isinstance(value, int) or isinstance(value, bool) or value < 0:
            raise SetupError(f"{SCRIPT_JS_RUST_BASELINE_REL}: {key} must be a non-negative integer")
    family_impls = baseline.get("family_impls")
    if not isinstance(family_impls, list) or not all(isinstance(name, str) for name in family_impls):
        raise SetupError(f"{SCRIPT_JS_RUST_BASELINE_REL}: family_impls must be a list of strings")
    return baseline


def check_script_js_rust_ratchet(root: Path) -> tuple[list[str], list[str]]:
    """Return (problems, notes)."""
    problems: list[str] = []
    notes: list[str] = []
    baseline = load_script_js_rust_baseline(root)
    count, total = measure_script_js_rust(root)
    found = script_js_family_impls(root)
    allowed_families = set(baseline["family_impls"])
    new_families = [name for name in found if name not in allowed_families]
    notes.append(
        f"script-js-rust-ratchet: {count} gameplay .rs files, {total} bytes, "
        f"{len(found)} Family impls, baseline {baseline['files']} files / {baseline['total_bytes']} bytes"
    )
    if total > baseline["total_bytes"]:
        problems.append(
            f"{SCRIPT_JS_GAMEPLAY_REL}: gameplay Rust is {total} bytes, above the baseline of "
            f"{baseline['total_bytes']} by {total - baseline['total_bytes']}; extract shared logic instead of growing script-js"
        )
    if count > baseline["files"]:
        problems.append(
            f"{SCRIPT_JS_GAMEPLAY_REL}: {count} gameplay .rs files, above the baseline of "
            f"{baseline['files']} by {count - baseline['files']}; move new files out of these directories"
        )
    for name in new_families:
        problems.append(
            f"script-js gameplay: `impl Family for {name}` is not in the baseline; "
            "new Families belong outside these directories"
        )
    if not problems and (
        total < baseline["total_bytes"]
        or count < baseline["files"]
        or len(found) < len(allowed_families)
    ):
        notes.append(
            "script-js-rust-ratchet: gameplay Rust shrank; lower the baseline with "
            "`python3 -B tools/ci/policy_guards.py script-js-rust-ratchet --update`"
        )
    return problems, notes


def update_script_js_rust_ratchet(root: Path) -> list[str]:
    baseline_path = root / SCRIPT_JS_RUST_BASELINE_REL
    baseline = load_script_js_rust_baseline(root)
    count, total = measure_script_js_rust(root)
    found = script_js_family_impls(root)
    if total > baseline["total_bytes"]:
        return [
            f"refusing to raise the baseline from {baseline['total_bytes']} to {total} bytes; "
            "the ratchet only moves down. Edit the file by hand if growth is approved."
        ]
    if count > baseline["files"]:
        return [
            f"refusing to raise the baseline from {baseline['files']} to {count} files; "
            "the ratchet only moves down. Edit the file by hand if growth is approved."
        ]
    added = [name for name in found if name not in baseline["family_impls"]]
    if added:
        return [
            "refusing to add `family_impls` entries for " + ", ".join(added) +
            "; the ratchet only moves down. Edit the file by hand if these Families are approved."
        ]
    baseline_path.write_text(
        json.dumps(
            {
                "scope": f"{SCRIPT_JS_GAMEPLAY_REL}/**/*.rs (excluding plumbing)",
                "files": count,
                "total_bytes": total,
                "family_impls": found,
            },
            indent=2,
        ) + "\n",
        encoding="utf-8",
    )
    return []


# ----------------------------------------------------------------- secrets-scan

SECRETS_ALLOWLIST_REL = "tools/ci/secrets-scan-allowlist.toml"
# Patterns are assembled from pieces so this file does not match itself.
_DASHES = "-" * 5
SECRET_PATTERNS = (
    ("private-key", re.compile(_DASHES + "BEGIN [A-Z0-9 ]*PRIVATE KEY" + _DASHES), False),
    ("github-token", re.compile(r"\bgh[po]" + "_[A-Za-z0-9]{16,}"), False),
    ("anthropic-token", re.compile("sk" + r"-ant-[A-Za-z0-9_-]{16,}"), False),
    ("openai-token", re.compile("sk" + r"-proj-[A-Za-z0-9_-]{16,}"), False),
    (
        "setup-path",
        re.compile("/Users/" + "acfrazier|/Volumes/" + "dev-scratch|/srv/" + "dev"),
        True,
    ),
)


def tracked_files(root: Path) -> list[str]:
    result = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z"], capture_output=True, check=False
    )
    if result.returncode != 0:
        raise SetupError(f"git ls-files failed: {result.stderr.decode(errors='replace').strip()}")
    return [
        path.decode("utf-8", "surrogateescape")
        for path in result.stdout.split(b"\0")
        if path and not path.decode("utf-8", "surrogateescape").startswith("vendor/")
    ]


def load_secrets_allowlist(root: Path) -> dict[str, int]:
    allowed: dict[str, int] = {}
    for entry in load_toml(root / SECRETS_ALLOWLIST_REL).get("allow", []):
        path, maximum = entry.get("path"), entry.get("max")
        if (
            not isinstance(path, str)
            or not isinstance(maximum, int)
            or isinstance(maximum, bool)
            or maximum < 1
            or not isinstance(entry.get("reason"), str)
        ):
            raise SetupError(f"{SECRETS_ALLOWLIST_REL}: each [[allow]] needs `path`, `max` >= 1 and `reason`")
        allowed[path] = maximum
    return allowed


def _secret_lines(root: Path, rel: str):
    """Numbered lines of a scannable file, or None when missing or binary."""
    path = root / rel
    if not path.is_file():
        return None
    data = path.read_bytes()
    if b"\0" in data[:8192]:
        return None
    return enumerate(data.decode("utf-8", "replace").splitlines(), start=1)


def _line_secret_problems(rel: str, number: int, line: str,
                          allowed: dict[str, int], allow_counts: dict[str, int]) -> list[str]:
    """Match one line; allow-listed hits are counted in `allow_counts`."""
    problems = []
    for kind, pattern, allowlistable in SECRET_PATTERNS:
        if not pattern.search(line):
            continue
        if allowlistable and rel in allowed:
            allow_counts[rel] = allow_counts.get(rel, 0) + 1
            if allow_counts[rel] <= allowed[rel]:
                continue
        problems.append(f"{rel}:{number}: {kind}")
    return problems


def scan_secrets(root: Path, files: list[str], allowed: dict[str, int]) -> tuple[list[str], list[str]]:
    """Return (problems, notes). Only the `setup-path` kind may be allow-listed."""
    problems: list[str] = []
    notes: list[str] = []
    allow_counts: dict[str, int] = {}
    for rel in files:
        lines = _secret_lines(root, rel)
        if lines is None:
            continue
        for number, line in lines:
            problems.extend(_line_secret_problems(rel, number, line, allowed, allow_counts))
    for rel, maximum in sorted(allowed.items()):
        seen = allow_counts.get(rel, 0)
        if seen < maximum:
            notes.append(f"secrets-scan: allow-list entry {rel} can shrink: {seen} < {maximum}")
    return problems, notes


# ------------------------------------------------------------------------- CLI


def report(guard: str, problems: list[str], notes: list[str] = ()) -> int:
    for note in notes:
        print(note)
    for problem in problems:
        print(f"{guard}: {problem}")
    if problems:
        print(f"{guard}: {len(problems)} problem(s)")
        return 1
    print(f"{guard}: ok")
    return 0


def _branch_names_report(root: Path, guard: str) -> int:
    branch = current_branch(root, dict(os.environ))
    if branch is None:
        print("branch-names: no branch to check (detached HEAD or pull request); ok")
        return 0
    return report(guard, check_branch_name(branch), [f"branch-names: checking `{branch}`"])


def _js_thinness_report(root: Path, guard: str, update: bool) -> int:
    if update:
        problems = update_js_thinness(root)
        if not problems:
            print(f"js-thinness: baseline rewritten to {measure_shim(root)[1]} bytes")
        return report(guard, problems)
    problems, notes = check_js_thinness(root)
    return report(guard, problems, notes)


def _script_js_rust_ratchet_report(root: Path, guard: str, update: bool) -> int:
    if update:
        problems = update_script_js_rust_ratchet(root)
        if not problems:
            count, total = measure_script_js_rust(root)
            print(f"script-js-rust-ratchet: baseline rewritten to {count} files, {total} bytes")
        return report(guard, problems)
    problems, notes = check_script_js_rust_ratchet(root)
    return report(guard, problems, notes)


GUARD_REPORTS = {
    "branch-names": lambda root, guard, args: _branch_names_report(root, guard),
    "versions": lambda root, guard, args: report(guard, check_versions(root)),
    "known-failures": lambda root, guard, args: report(guard, check_known_failures(root, workflow_lanes(root))),
    "gitignore-hygiene": lambda root, guard, args: report(guard, check_gitignore(root)),
    "no-anyhow": lambda root, guard, args: report(guard, check_no_anyhow(root)),
    "js-thinness": lambda root, guard, args: _js_thinness_report(root, guard, args.update),
    "script-js-rust-ratchet": lambda root, guard, args: _script_js_rust_ratchet_report(
        root, guard, args.update
    ),
    "secrets-scan": lambda root, guard, args: report(
        guard, *scan_secrets(root, tracked_files(root), load_secrets_allowlist(root))
    ),
}


def run_guard(args: argparse.Namespace) -> int:
    root = args.root.resolve()
    guard = args.guard
    handler = GUARD_REPORTS.get(guard)
    if handler is None:
        raise SetupError(f"unknown guard `{guard}`")
    return handler(root, guard, args)


# ------------------------------------------------------------------- self-test


def self_test() -> int:
    from policy_guards_selftest import GuardTests

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(GuardTests)
    return 0 if unittest.TextTestRunner(verbosity=1).run(suite).wasSuccessful() else 1


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Repository policy guards.")
    parser.add_argument("guard", nargs="?", choices=(
        "branch-names", "versions", "known-failures", "gitignore-hygiene", "no-anyhow", "js-thinness",
        "script-js-rust-ratchet", "secrets-scan",
    ))
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    parser.add_argument("--update", action="store_true", help="js-thinness/script-js-rust-ratchet: lower the baseline to the current size")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if args.guard is None:
        parser.error("name a guard or pass --self-test")
    try:
        return run_guard(args)
    except SetupError as error:
        print(f"{args.guard}: error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
