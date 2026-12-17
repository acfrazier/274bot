#!/usr/bin/env python3
"""Frontend parity census: which `OperatorCommand` variants each surface submits.

Reads the variant list of `OperatorCommand` in `crates/frontend-core/src/command/kinds.rs`.
When a variant carries a nested sub-enum payload (e.g. `Session(SessionCommand)`),
discovery recurses into that enum and reports its leaf variants instead of the
group name. Finds each leaf's qualified use in the product sources (test files and
`#[cfg(test)]` modules excluded) of `crates/panel` and `crates/tui`. A variant
that only one surface names, or that neither names, must be listed in
`allowlist.toml` with the exact coverage it has. A new gap, a stale entry and a
renamed variant all fail the check, so the gap list only changes on purpose.

The scan is syntactic: a variant a surface reaches through a frontend-core
helper (a fleet plan, a world switch) is not seen as submitted by that surface.
List it with `panel = false`, `tui = false` and say which helper routes it.

    python3 -B tools/frontend-parity/census.py             # check
    python3 -B tools/frontend-parity/census.py --table     # print the coverage table
    python3 -B tools/frontend-parity/census.py --self-test
"""

from __future__ import annotations

import argparse
import re
import sys
import tempfile
import unittest
from pathlib import Path

if sys.version_info < (3, 11):
    sys.stderr.write(f"census.py requires Python 3.11+ (found {sys.version.split()[0]})\n")
    raise SystemExit(2)

import tomllib

HERE = Path(__file__).resolve().parent
DEFAULT_ROOT = HERE.parents[1]
COMMAND_REL = "crates/frontend-core/src/command/kinds.rs"
SURFACES = ("panel", "tui")
TEST_PATH_RE = re.compile(r"(^|/)tests?/|_tests?\.rs$|(^|/)tests?\.rs$|test_support|test_alloc")
USE_RE = re.compile(r"\b([A-Z][A-Za-z0-9]*)::([A-Z][A-Za-z0-9]*)")
ENUM_RE = re.compile(r"\benum\s+([A-Z][A-Za-z0-9]*)(?:\s*<[^>{}]*>)?\s*\{")

# Comments and literals: matched in one pass so a `//` inside a string, or a
# brace inside a literal, cannot confuse the later scans.
NOISE_RE = re.compile(
    r"""//[^\n]*"""
    r"""|/\*.*?\*/"""
    r"""|r(?P<h>\#*)".*?"(?P=h)"""
    r"""|"(?:\\.|[^"\\])*\""""
    r"""|'(?:\\.[^']*|[^'\\\n])'""",
    re.DOTALL,
)


def strip_noise(text: str) -> str:
    return NOISE_RE.sub(lambda match: " " * len(match.group(0)) if "\n" not in match.group(0) else "\n" * match.group(0).count("\n"), text)


def balanced_end(text: str, open_index: int) -> int:
    """Index just past the bracket that closes the one at `open_index`."""
    pairs = {"(": ")", "{": "}", "[": "]"}
    stack = [pairs[text[open_index]]]
    index = open_index + 1
    while stack and index < len(text):
        char = text[index]
        if char in pairs:
            stack.append(pairs[char])
        elif char == stack[-1]:
            stack.pop()
        index += 1
    if stack:
        raise ValueError("unbalanced brackets")
    return index


def enum_declarations(clean: str) -> dict[str, str]:
    """Map each enum declared in `clean` to its body, keyed by variant-safe name."""
    declarations = {}
    for match in ENUM_RE.finditer(clean):
        open_index = match.end() - 1
        declarations[match.group(1)] = clean[open_index + 1 : balanced_end(clean, open_index) - 1]
    return declarations


def split_variants(body: str) -> list[str]:
    """Top-level comma-separated variant pieces, with attributes blanked out."""
    body = re.sub(r"#\s*\[", "#[", body)
    while (attr := body.find("#[")) != -1:
        end = balanced_end(body, attr + 1)
        body = body[:attr] + " " * (end - attr) + body[end:]
    pieces, depth, piece = [], 0, ""
    for char in body + ",":
        if char in "({[":
            depth += 1
        elif char in ")}]":
            depth -= 1
        if char == "," and depth == 0:
            pieces.append(piece)
            piece = ""
        else:
            piece += char
    return pieces


def variant_parts(piece: str) -> tuple[str, str | None] | None:
    """Variant name and nested enum name, or None for non-variant pieces.

    The nested enum name is returned only for the group shape `Name(EnumType)`:
    a single tuple payload that is exactly one declared enum type. Struct
    payloads, multi-field tuples and plain scalar payloads are leaves.
    """
    name = re.match(r"\s*([A-Z][A-Za-z0-9]*)", piece)
    if name is None:
        return None
    rest = piece[name.end() :].lstrip()
    if not rest.startswith("("):
        return name.group(1), None
    payload = rest[1 : balanced_end(rest, 0) - 1]
    nested = re.fullmatch(r"\s*([A-Z][A-Za-z0-9]*)\s*", payload)
    return name.group(1), nested.group(1) if nested else None


def command_leaves(source: str) -> list[tuple[str, str]]:
    """Leaf variant names reachable from `OperatorCommand`, depth first.

    A variant of the group shape `Name(EnumType)` — a single tuple payload that
    is a command enum declared in the same source — is expanded: discovery
    continues into that enum (e.g. `Session(SessionCommand)` yields
    `SessionCommand`'s variants). Any other variant is reported by its own name.
    Enums not reachable from `OperatorCommand` are never scanned.
    """
    clean = strip_noise(source)
    declarations = enum_declarations(clean)
    if not re.search(r"\bpub enum OperatorCommand\s*(?:<[^>{}]*>)?\s*\{", clean):
        raise ValueError("`pub enum OperatorCommand` not found")
    variants: list[tuple[str, str]] = []

    def collect(enum: str, active: frozenset[str]) -> None:
        if enum in active:
            raise ValueError(f"cyclic enum payload involving `{enum}`")
        for piece in split_variants(declarations[enum]):
            parts = variant_parts(piece)
            if parts is None:
                continue
            name, nested = parts
            if nested and nested.endswith("Command") and nested in declarations:
                collect(nested, active | {enum})
            else:
                variants.append((enum, name))

    collect("OperatorCommand", frozenset())
    return variants


def operator_variants(source: str) -> list[str]:
    return [name for _, name in command_leaves(source)]


def drop_test_modules(clean: str) -> str:
    out, last = [], 0
    for match in re.finditer(r"#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{", clean):
        if match.start() < last:
            continue
        end = balanced_end(clean, match.end() - 1)
        out.append(clean[last : match.start()])
        last = end
    out.append(clean[last:])
    return "".join(out)


def surface_uses(root: Path, surface: str) -> set[tuple[str, str]]:
    used: set[tuple[str, str]] = set()
    base = root / "crates" / surface / "src"
    for path in sorted(base.rglob("*.rs")):
        if TEST_PATH_RE.search(path.relative_to(base).as_posix()):
            continue
        clean = drop_test_modules(strip_noise(path.read_text(encoding="utf-8", errors="replace")))
        used.update(USE_RE.findall(clean))
    return used


def coverage(root: Path) -> dict[str, dict[str, bool]]:
    leaves = command_leaves((root / COMMAND_REL).read_text(encoding="utf-8"))
    uses = {surface: surface_uses(root, surface) for surface in SURFACES}
    return {name: {surface: (owner, name) in uses[surface] for surface in SURFACES}
            for owner, name in leaves}


def load_allowlist(path: Path) -> dict[str, dict]:
    entries: dict[str, dict] = {}
    for entry in tomllib.loads(path.read_text(encoding="utf-8")).get("variant", []):
        name = entry.get("name")
        if (
            not isinstance(name, str)
            or not all(isinstance(entry.get(surface), bool) for surface in SURFACES)
            or not isinstance(entry.get("reason"), str)
            or not entry["reason"].strip()
        ):
            raise ValueError("each [[variant]] needs `name`, boolean `panel` and `tui`, and a `reason`")
        if name in entries:
            raise ValueError(f"duplicate allow-list entry `{name}`")
        entries[name] = entry
    return entries


def check(actual: dict[str, dict[str, bool]], allowed: dict[str, dict]) -> list[str]:
    problems = []
    for name, seen in actual.items():
        listed = allowed.get(name)
        if all(seen.values()):
            if listed is not None:
                problems.append(f"{name}: both surfaces submit it; remove its allow-list entry")
            continue
        label = f"panel={seen['panel']} tui={seen['tui']}"
        if listed is None:
            problems.append(f"{name}: {label} is not on the allow-list; add the missing surface or list it with a reason")
        elif any(listed[surface] != seen[surface] for surface in SURFACES):
            problems.append(
                f"{name}: allow-list says panel={listed['panel']} tui={listed['tui']} but the sources say {label}"
            )
    for name in sorted(set(allowed) - set(actual)):
        problems.append(f"{name}: allow-listed but not an OperatorCommand variant")
    return problems


def run(root: Path, show_table: bool) -> int:
    actual = coverage(root)
    if show_table:
        for name, seen in actual.items():
            print(f"{name}\t{'panel' if seen['panel'] else '-'}\t{'tui' if seen['tui'] else '-'}")
        return 0
    problems = check(actual, load_allowlist(root / "tools/frontend-parity/allowlist.toml"))
    for problem in problems:
        print(f"frontend-parity: {problem}")
    full = sum(all(seen.values()) for seen in actual.values())
    print(f"frontend-parity: {len(actual)} variants, {full} on both surfaces, {len(actual) - full} allow-listed")
    return 1 if problems else 0


class CensusTests(unittest.TestCase):
    ENUM = """
//! docs mention OperatorCommand::Ghost
pub enum OperatorCommand {
    // --- group ---
    /// Doc.
    Load,
    #[cfg(feature = "js")]
    Pick(u16, Vec<(u8, u8)>),
    Struct { a: u8, b: Option<(u8, u8)> },
    Quit,
}
"""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.write(COMMAND_REL, self.ENUM)
        self.write("tools/frontend-parity/allowlist.toml", "")

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write(self, rel: str, content: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    def test_variants(self) -> None:
        self.assertEqual(operator_variants(self.ENUM), ["Load", "Pick", "Struct", "Quit"])

    def test_nested_enum_variants(self) -> None:
        source = """
pub enum OperatorCommand {
    Session(SessionCommand),
    Vault(VaultCommand),
    Quit,
}
pub enum SessionCommand {
    Load,
    SetAutoLogin(bool),
    Close { reason: FormClose },
}
pub enum VaultCommand {
    Unlock(VaultInnerCommand),
    Lock,
}
pub enum VaultInnerCommand {
    Reveal,
}
pub enum FormClose {
    Cancel,
}
pub enum Unrelated {
    Ghost,
}
"""
        self.assertEqual(
            operator_variants(source),
            ["Load", "SetAutoLogin", "Close", "Reveal", "Lock", "Quit"],
        )

    def test_nested_payload_plain_types_stay_leaf(self) -> None:
        source = """
pub enum OperatorCommand {
    Pick(u16, Vec<(u8, u8)>),
    Struct { a: u8, b: Option<(u8, u8)> },
    SetMode(Other),
}
pub enum Other {
    Padding(u8),
}
"""
        self.assertEqual(operator_variants(source), ["Pick", "Struct", "SetMode"])

    def test_coverage_ignores_noise_and_tests(self) -> None:
        self.write("crates/panel/src/a.rs", 'fn f() { c(OperatorCommand::Load); c(OperatorCommand::Quit); }\n')
        self.write(
            "crates/tui/src/a.rs",
            '// OperatorCommand::Quit\n'
            'const S: &str = "OperatorCommand::Quit {";\n'
            "fn f() { c(OperatorCommand::Load); c(OperatorCommand::Pick(1, v)); }\n"
            "#[cfg(test)]\nmod tests { fn t() { c(OperatorCommand::Struct { a: 1, b: None }); } }\n",
        )
        self.write("crates/tui/src/a_tests.rs", "fn t() { c(OperatorCommand::Struct { a: 1, b: None }); }\n")
        self.assertEqual(
            coverage(self.root),
            {
                "Load": {"panel": True, "tui": True},
                "Pick": {"panel": False, "tui": True},
                "Struct": {"panel": False, "tui": False},
                "Quit": {"panel": True, "tui": False},
            },
        )

    def test_new_gap_stale_entry_and_renamed_variant_fail(self) -> None:
        actual = {
            "Load": {"panel": True, "tui": True},
            "Pick": {"panel": False, "tui": True},
            "Quit": {"panel": True, "tui": False},
        }
        allowed = {
            "Pick": {"panel": False, "tui": True, "reason": "r"},
            "Quit": {"panel": True, "tui": False, "reason": "r"},
        }
        self.assertEqual(check(actual, allowed), [])
        self.assertEqual(len(check(actual, {"Pick": allowed["Pick"]})), 1, "new gap")
        self.assertEqual(len(check(actual, {**allowed, "Load": {"panel": True, "tui": True, "reason": "r"}})), 1, "stale")
        self.assertEqual(len(check(actual, {**allowed, "Quit": {"panel": False, "tui": False, "reason": "r"}})), 1, "wrong flags")
        self.assertEqual(len(check(actual, {**allowed, "Gone": {"panel": True, "tui": False, "reason": "r"}})), 1, "renamed")

    def test_allowlist_schema(self) -> None:
        path = self.root / "tools/frontend-parity/allowlist.toml"
        path.write_text('[[variant]]\nname = "A"\npanel = true\ntui = false\nreason = "r"\n')
        self.assertEqual(list(load_allowlist(path)), ["A"])
        for broken in ('[[variant]]\nname = "A"\npanel = true\nreason = "r"\n',
                       '[[variant]]\nname = "A"\npanel = true\ntui = false\nreason = " "\n'):
            path.write_text(broken)
            with self.assertRaises(ValueError):
                load_allowlist(path)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Frontend parity census over OperatorCommand variants.")
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    parser.add_argument("--table", action="store_true", help="print each variant and the surfaces that submit it")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(CensusTests)
        return 0 if unittest.TextTestRunner(verbosity=1).run(suite).wasSuccessful() else 1
    try:
        return run(args.root.resolve(), args.table)
    except (OSError, ValueError, tomllib.TOMLDecodeError) as error:
        print(f"frontend-parity: error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
