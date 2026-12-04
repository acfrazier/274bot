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
import shutil
import subprocess
import sys
import tempfile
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


def check_known_failures(root: Path, lanes: set[str]) -> list[str]:
    path = root / KNOWN_FAILURES_REL
    data = load_toml(path)
    entries = data.get("failure")
    if not isinstance(entries, list) or not entries:
        return [f"{KNOWN_FAILURES_REL}: needs at least one [[failure]] table"]
    problems = []
    seen: set[str] = set()
    for position, entry in enumerate(entries, start=1):
        where = f"{KNOWN_FAILURES_REL}: failure #{position}"
        if not isinstance(entry, dict):
            problems.append(f"{where}: must be a table")
            continue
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


def check_no_anyhow(root: Path) -> list[str]:
    problems = []
    for manifest_path in crate_manifests(root):
        rel = manifest_path.relative_to(root).as_posix()
        for label, table in dependency_tables(load_toml(manifest_path)):
            for name, spec in table.items():
                package = spec.get("package") if isinstance(spec, dict) else None
                if name == "anyhow" or package == "anyhow":
                    problems.append(
                        f"{rel}: [{label}] declares anyhow; library errors use thiserror enums"
                    )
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
    for path in shim_files(root):
        rel = path.relative_to(root).as_posix()
        for number, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), start=1):
            for pattern, label in FORBIDDEN_JS_APIS:
                if pattern.search(line):
                    problems.append(f"{rel}:{number}: forbidden API `{label}` in the JS shim")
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


def scan_secrets(root: Path, files: list[str], allowed: dict[str, int]) -> tuple[list[str], list[str]]:
    """Return (problems, notes). Only the `setup-path` kind may be allow-listed."""
    problems: list[str] = []
    notes: list[str] = []
    allow_counts: dict[str, int] = {}
    for rel in files:
        path = root / rel
        if not path.is_file():
            continue
        data = path.read_bytes()
        if b"\0" in data[:8192]:
            continue
        for number, line in enumerate(data.decode("utf-8", "replace").splitlines(), start=1):
            for kind, pattern, allowlistable in SECRET_PATTERNS:
                if not pattern.search(line):
                    continue
                if allowlistable and rel in allowed:
                    allow_counts[rel] = allow_counts.get(rel, 0) + 1
                    if allow_counts[rel] <= allowed[rel]:
                        continue
                problems.append(f"{rel}:{number}: {kind}")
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


def run_guard(args: argparse.Namespace) -> int:
    root = args.root.resolve()
    guard = args.guard
    if guard == "branch-names":
        branch = current_branch(root, dict(os.environ))
        if branch is None:
            print("branch-names: no branch to check (detached HEAD or pull request); ok")
            return 0
        return report(guard, check_branch_name(branch), [f"branch-names: checking `{branch}`"])
    if guard == "versions":
        return report(guard, check_versions(root))
    if guard == "known-failures":
        return report(guard, check_known_failures(root, workflow_lanes(root)))
    if guard == "gitignore-hygiene":
        return report(guard, check_gitignore(root))
    if guard == "no-anyhow":
        return report(guard, check_no_anyhow(root))
    if guard == "js-thinness":
        if args.update:
            problems = update_js_thinness(root)
            if not problems:
                print(f"js-thinness: baseline rewritten to {measure_shim(root)[1]} bytes")
            return report(guard, problems)
        problems, notes = check_js_thinness(root)
        return report(guard, problems, notes)
    if guard == "secrets-scan":
        problems, notes = scan_secrets(root, tracked_files(root), load_secrets_allowlist(root))
        return report(guard, problems, notes)
    raise SetupError(f"unknown guard `{guard}`")


# ------------------------------------------------------------------- self-test


class GuardTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write(self, rel: str, content: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    def test_branch_names(self) -> None:
        for good in ("dev", "main", "release/0.3.1", "bh-fix", "t4-step2b-repo-ci", "feature/js-thin"):
            self.assertEqual(check_branch_name(good), [], good)
        for bad in ("codex-fix", "claude-x", "wip/cursor-thing", "gemini-1", "qwen-2", "grok-a", "openai-b", "anthropic-c"):
            self.assertEqual(len(check_branch_name(bad)), 1, bad)
        for bad in ("release/1.0.0", "release/0.3", "release/0.3.1-rc1", "release/v0.3.1"):
            self.assertEqual(len(check_branch_name(bad)), 1, bad)

    def test_branch_from_environment(self) -> None:
        pushed = {"GITHUB_ACTIONS": "true", "GITHUB_EVENT_NAME": "push", "GITHUB_REF_TYPE": "branch", "GITHUB_REF_NAME": "dev"}
        self.assertEqual(current_branch(self.root, pushed), "dev")
        self.assertIsNone(current_branch(self.root, {**pushed, "GITHUB_EVENT_NAME": "pull_request"}))
        self.assertIsNone(current_branch(self.root, {**pushed, "GITHUB_REF_TYPE": "tag"}))

    def versions_fixture(self, workspace: str, crates: dict[str, str]) -> None:
        shutil.rmtree(self.root / "crates", ignore_errors=True)
        self.write("Cargo.toml", f'[workspace]\nmembers = []\n[workspace.package]\nversion = "{workspace}"\n')
        for name, body in crates.items():
            self.write(f"crates/{name}/Cargo.toml", f'[package]\nname = "{name}"\n{body}\n')

    def test_versions(self) -> None:
        self.versions_fixture("0.3.1", {"a": "version.workspace = true", "b": 'version = "0.3.1"'})
        self.assertEqual(check_versions(self.root), [])
        self.versions_fixture("0.3.1", {"a": 'version = "0.3.0"'})
        self.assertEqual(len(check_versions(self.root)), 1)
        self.versions_fixture("0.3.1", {"a": 'version = "1.0.0"'})
        self.assertEqual(len(check_versions(self.root)), 1)
        self.versions_fixture("0.3.1", {"a": ""})
        self.assertEqual(len(check_versions(self.root)), 1)
        self.versions_fixture("0.3.1-rc", {"a": "version.workspace = true"})
        self.assertEqual(len(check_versions(self.root)), 1)

    def test_known_failures(self) -> None:
        lanes = {"workspace"}
        good = (
            '[[failure]]\nid = "one"\nplatform = "macos"\nlane = "workspace"\ntest = "t"\nreason = "r"\n'
        )
        self.write(KNOWN_FAILURES_REL, good)
        self.assertEqual(check_known_failures(self.root, lanes), [])
        for broken in (
            good.replace('platform = "macos"', 'platform = "beos"'),
            good.replace('lane = "workspace"', 'lane = "nope"'),
            good.replace('reason = "r"\n', ""),
            good.replace('id = "one"', 'id = "One Two"'),
            good + good,
            good + 'surprise = "x"\n',
            "",
        ):
            self.write(KNOWN_FAILURES_REL, broken)
            self.assertNotEqual(check_known_failures(self.root, lanes), [], broken)

    def test_gitignore_hygiene(self) -> None:
        self.write(".gitignore", "\n".join(["/target", ".DS_Store", "/AGENTS.md", ".omp/", "docs/superpowers/",
                                            "STATE.md", "execution.md", "*.vault", "/crates/api/data/game-data/"]) + "\n")
        self.assertEqual(check_gitignore(self.root), [])
        self.write(".gitignore", "/target\n# .omp/\n")
        problems = check_gitignore(self.root)
        self.assertTrue(any("`.omp/`" in problem for problem in problems), problems)
        self.assertTrue(any("`*.vault`" in problem for problem in problems), problems)

    def test_no_anyhow(self) -> None:
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nserde = "1"\n[dev-dependencies]\nanyhow = "1"\n')
        self.assertEqual(check_no_anyhow(self.root), [])
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nanyhow = "1"\n')
        self.assertEqual(len(check_no_anyhow(self.root)), 1)
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nerr = { version = "1", package = "anyhow" }\n')
        self.assertEqual(len(check_no_anyhow(self.root)), 1)
        self.write("crates/a/Cargo.toml", '[package]\nname = "a"\n[target.\'cfg(unix)\'.dependencies]\nanyhow = "1"\n')
        self.assertEqual(len(check_no_anyhow(self.root)), 1)

    def test_js_thinness(self) -> None:
        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\n")
        self.write(f"{JS_SHIM_REL}/data/b.js", "export const b = 2;\n")
        _, total = measure_shim(self.root)
        self.write(JS_THIN_BASELINE_REL, json.dumps({"total_bytes": total}))
        problems, notes = check_js_thinness(self.root)
        self.assertEqual(problems, [])
        self.assertIn("headroom 0", notes[0])

        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\nexport const more = 3;\n")
        problems, _ = check_js_thinness(self.root)
        self.assertEqual(len(problems), 1)
        self.assertIn("exceeds the baseline", problems[0])

        self.write(JS_THIN_BASELINE_REL, json.dumps({"total_bytes": 10_000}))
        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\n")
        _, notes = check_js_thinness(self.root)
        self.assertTrue(any("shrank" in note for note in notes), notes)
        self.assertEqual(update_js_thinness(self.root), [])
        self.assertEqual(json.loads((self.root / JS_THIN_BASELINE_REL).read_text())["total_bytes"], total)
        self.write(f"{JS_SHIM_REL}/a.js", "export const a = 1;\nexport const more = 3;\n")
        self.assertEqual(len(update_js_thinness(self.root)), 1)

    def test_js_forbidden_apis(self) -> None:
        self.write(JS_THIN_BASELINE_REL, json.dumps({"total_bytes": 100_000}))
        self.write(f"{JS_SHIM_REL}/ok.js", "const prefetch = 1; prefetch(2); refetch(3); // no network\n")
        self.assertEqual(check_js_thinness(self.root)[0], [])
        for source in ("await fetch(url);", "new XMLHttpRequest();", "const m = require('x');", "eval(code);"):
            self.write(f"{JS_SHIM_REL}/bad.js", source + "\n")
            problems, _ = check_js_thinness(self.root)
            self.assertEqual(len(problems), 1, source)
            self.assertIn("bad.js:1", problems[0])

    def test_secrets_scan(self) -> None:
        setup_path = "/Volumes/" + "dev-scratch/evidence"
        key = _DASHES + "BEGIN RSA PRIVATE KEY" + _DASHES
        token = "gh" + "p_" + "A" * 24
        self.write("docs/clean.md", "nothing to see; ghp_short and sk-antler are fine\n")
        self.write("src/path.rs", f'let p = "{setup_path}";\n')
        self.write("src/key.pem", key + "\n")
        self.write("src/token.txt", f"token={token}\n")
        self.write("src/binary.bin", "\0" + setup_path)
        files = ["docs/clean.md", "src/path.rs", "src/key.pem", "src/token.txt", "src/binary.bin"]
        problems, _ = scan_secrets(self.root, files, {})
        self.assertEqual(
            sorted(problems),
            ["src/key.pem:1: private-key", "src/path.rs:1: setup-path", "src/token.txt:1: github-token"],
        )
        problems, notes = scan_secrets(self.root, files, {"src/path.rs": 1, "src/key.pem": 5, "docs/clean.md": 2})
        self.assertEqual(sorted(problems), ["src/key.pem:1: private-key", "src/token.txt:1: github-token"])
        self.assertEqual(len(notes), 2)  # the unused key.pem and clean.md entries can shrink
        self.write("src/path.rs", f'let p = "{setup_path}";\nlet q = "{setup_path}";\n')
        problems, _ = scan_secrets(self.root, ["src/path.rs"], {"src/path.rs": 1})
        self.assertEqual(problems, ["src/path.rs:2: setup-path"])


def self_test() -> int:
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(GuardTests)
    return 0 if unittest.TextTestRunner(verbosity=1).run(suite).wasSuccessful() else 1


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Repository policy guards.")
    parser.add_argument("guard", nargs="?", choices=(
        "branch-names", "versions", "known-failures", "gitignore-hygiene", "no-anyhow", "js-thinness", "secrets-scan",
    ))
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    parser.add_argument("--update", action="store_true", help="js-thinness: lower the baseline to the current size")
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
