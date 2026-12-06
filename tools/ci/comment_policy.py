#!/usr/bin/env python3
"""Mandatory-only Rust comment policy.

`.kissconfig` sets `comment_removal_enabled = false` because kiss's built-in
comment rule also bans `// SAFETY:` blocks and engine/content provenance
citations. This guard replaces it with the exact 274bot rule for `*.rs`:

Allowed:
  * Rust doc comments: `///`, `//!`, `/** */`, `/*! */`.
  * A contiguous `//` block or a non-doc `/* */` block that starts with a
    mandatory tag (SAFETY:, ENGINE:, CONTENT:, CLIENT:, ORACLE:, MEASURED:,
    INVARIANT:, FIXTURE:), or that cites a source line (`PlayerOps.ts:448-452`)
    or names `engine/`, `content/`, `src/lostcity`, `vendor/fr-client-rust` or
    `rs2b0t`.
Everything else is flagged as `relpath:line: non-mandatory comment`.

The scanner follows Rust's lexical grammar, so `//` or `/*` inside strings,
byte/c strings, raw strings, char literals and lifetimes are never comments,
and block comments nest. `////` and `/**/` are ordinary comments, not docs.

    python3 -B tools/ci/comment_policy.py [--root DIR] [PATH...]
    python3 -B tools/ci/comment_policy.py --strip [--root DIR] [PATH...]
    python3 -B tools/ci/comment_policy.py --self-test

Uses only Python 3.11+ stdlib. Exits 0 when clean, 1 on violations, 2 on a
setup error.
"""

from __future__ import annotations

import argparse
import bisect
import contextlib
import io
import re
import sys
import tempfile
import unittest
from dataclasses import dataclass
from pathlib import Path

if sys.version_info < (3, 11):
    sys.stderr.write(
        f"comment_policy.py requires Python 3.11+ (found {sys.version.split()[0]})\n"
    )
    raise SystemExit(2)

DEFAULT_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_DIRS = ("crates", "tools")
SKIPPED_COMPONENTS = frozenset({"vendor", "target", ".git"})
SKIPPED_PREFIXES = (
    "crates/script-js/schema/generated/",
    "crates/script-js/tests/upstream/",
)

TAGS = ("SAFETY", "ENGINE", "CONTENT", "CLIENT", "ORACLE", "MEASURED", "INVARIANT", "FIXTURE")
TAG_RE = re.compile(r"^(?:" + "|".join(TAGS) + r"):")
PROVENANCE_RE = re.compile(
    r"[A-Za-z0-9_.-]+\.(?:ts|rs2|cs2|java|js|mjs|rs):[0-9]+"
    r"|(?<![A-Za-z0-9_])engine/"
    r"|(?<![A-Za-z0-9_])content/"
    r"|src/lostcity"
    r"|vendor/fr-client-rust"
    r"|rs2b0t"
)

# Starts of everything the scanner must react to: comments, quotes, and the
# raw-string prefixes (`r`, `br`, `cr` followed by `#*"`).
TOKEN_RE = re.compile(r"//|/\*|\"|'|(?<![A-Za-z0-9_])(?:br|cr|r)(?=#*\")")
STRING_SPECIAL_RE = re.compile(r"[\\\"]")
BLOCK_EDGE_RE = re.compile(r"/\*|\*/")
IDENT_CHAR_RE = re.compile(r"[A-Za-z0-9_]")


class LexError(Exception):
    """Raised for source the Rust lexer cannot close (unterminated literal)."""


@dataclass(frozen=True)
class Comment:
    block: bool
    start: int
    end: int
    line: int
    end_line: int
    text: str
    standalone: bool

    @property
    def is_doc(self) -> bool:
        text = self.text
        if self.block:
            if text.startswith("/*!"):
                return True
            return text.startswith("/**") and not text.startswith("/***") and text != "/**/"
        if text.startswith("//!"):
            return True
        return text.startswith("///") and not text.startswith("////")

    @property
    def body_lines(self) -> list[str]:
        if not self.block:
            return [self.text[2:].strip()]
        inner = self.text[2:-2]
        return [line.strip().lstrip("*").strip() for line in inner.split("\n")]

    @property
    def starts_with_tag(self) -> bool:
        for line in self.body_lines:
            if line:
                return TAG_RE.match(line) is not None
        return False


@dataclass(frozen=True)
class Group:
    """A contiguous run of comments the policy judges as one unit."""

    comments: tuple[Comment, ...]

    @property
    def start(self) -> int:
        return self.comments[0].start

    @property
    def end(self) -> int:
        return self.comments[-1].end

    @property
    def line(self) -> int:
        return self.comments[0].line

    @property
    def mandatory(self) -> bool:
        if self.comments[0].starts_with_tag:
            return True
        text = "\n".join(line for comment in self.comments for line in comment.body_lines)
        return PROVENANCE_RE.search(text) is not None


def skip_string(text: str, index: int) -> int:
    """Index just past the closing quote of the string opened before `index`."""
    while True:
        match = STRING_SPECIAL_RE.search(text, index)
        if match is None:
            raise LexError("unterminated string literal")
        if match.group() == '"':
            return match.end()
        index = match.start() + 2


def skip_raw_string(text: str, index: int) -> int:
    """Index past a raw string whose prefix (`r`, `br`, `cr`) ends at `index`."""
    hashes = 0
    while text[index] == "#":
        hashes += 1
        index += 1
    closing = '"' + "#" * hashes
    found = text.find(closing, index + 1)
    if found < 0:
        raise LexError("unterminated raw string literal")
    return found + len(closing)


def skip_quote(text: str, index: int) -> int:
    """Handle `'` at `index`: char literal (return past it) or lifetime."""
    following = text[index + 1 : index + 2]
    if following == "\\":
        close = text.find("'", index + 3)
        if close < 0:
            raise LexError("unterminated char literal")
        return close + 1
    if following and text[index + 2 : index + 3] == "'":
        return index + 3
    return index + 1


def skip_block_comment(text: str, index: int) -> int:
    depth = 0
    while True:
        match = BLOCK_EDGE_RE.search(text, index)
        if match is None:
            raise LexError("unterminated block comment")
        depth += 1 if match.group() == "/*" else -1
        index = match.end()
        if depth == 0:
            return index


def line_comment_end(text: str, index: int) -> int:
    end = text.find("\n", index)
    if end < 0:
        return len(text)
    return end - 1 if end > index and text[end - 1] == "\r" else end


def scan_comments(text: str) -> list[Comment]:
    """Every comment in `text` per Rust's lexical grammar, in source order."""
    newlines = [match.start() for match in re.finditer("\n", text)]
    comments: list[Comment] = []
    index = 0
    while True:
        match = TOKEN_RE.search(text, index)
        if match is None:
            return comments
        token = match.group()
        if token in ("//", "/*"):
            if token == "//":
                end = line_comment_end(text, match.start())
            else:
                end = skip_block_comment(text, match.start())
            comments.append(make_comment(text, newlines, token == "/*", match.start(), end))
            index = end
        elif token == '"':
            index = skip_string(text, match.end())
        elif token == "'":
            index = skip_quote(text, match.start())
        else:
            index = skip_raw_string(text, match.end())


def make_comment(text: str, newlines: list[int], block: bool, start: int, end: int) -> Comment:
    line = bisect.bisect_left(newlines, start) + 1
    end_line = bisect.bisect_left(newlines, end) + 1
    line_start = text.rfind("\n", 0, start) + 1
    return Comment(
        block=block,
        start=start,
        end=end,
        line=line,
        end_line=end_line,
        text=text[start:end],
        standalone=text[line_start:start].strip() == "",
    )


def group_comments(comments: list[Comment]) -> list[Group]:
    """Group non-doc comments: consecutive standalone `//` lines form one block,
    split before any line that opens with a mandatory tag."""
    groups: list[list[Comment]] = []
    previous: Comment | None = None
    for comment in comments:
        if comment.is_doc:
            previous = None
            continue
        joins = (
            previous is not None
            and not comment.block
            and not previous.block
            and comment.standalone
            and previous.standalone
            and comment.line == previous.end_line + 1
            and not comment.starts_with_tag
        )
        if joins:
            groups[-1].append(comment)
        else:
            groups.append([comment])
        previous = comment
    return [Group(tuple(group)) for group in groups]


def find_violations(text: str) -> list[Group]:
    return [group for group in group_comments(scan_comments(text)) if not group.mandatory]


@dataclass
class Cut:
    start: int
    end: int
    whole_lines: bool
    replacement: str = ""


def line_bounds(text: str, start: int, end: int) -> tuple[int, int]:
    """Start of the line holding `start` and end (before newline) of `end`'s line."""
    line_start = text.rfind("\n", 0, start) + 1
    newline = text.find("\n", end)
    line_end = len(text) if newline < 0 else newline
    if line_end > end and text[line_end - 1 : line_end] == "\r":
        line_end -= 1
    return line_start, line_end


def plan_cut(text: str, group: Group) -> Cut:
    start, end = group.start, group.end
    line_start, line_end = line_bounds(text, start, end)
    before, after = text[line_start:start], text[end:line_end]
    if before.strip() == "" and after.strip() == "":
        newline = text.find("\n", line_end)
        return Cut(line_start, len(text) if newline < 0 else newline + 1, True)
    if after.strip() == "":
        return Cut(start - (len(before) - len(before.rstrip())), line_end, False)
    replacement = ""
    cut_end = end
    if before[-1:].isspace() and after[:1].isspace():
        cut_end = end + (len(after) - len(after.lstrip()))
    elif IDENT_CHAR_RE.match(before[-1:]) and IDENT_CHAR_RE.match(after[:1]):
        replacement = " "
    return Cut(start, cut_end, False, replacement)


def merge_whole_line_cuts(cuts: list[Cut]) -> list[Cut]:
    merged: list[Cut] = []
    for cut in cuts:
        last = merged[-1] if merged else None
        if last is not None and last.whole_lines and cut.whole_lines and cut.start <= last.end:
            last.end = max(last.end, cut.end)
        else:
            merged.append(cut)
    return merged


def blank_line_at(text: str, index: int) -> int | None:
    """End (past newline) of the blank line starting at `index`, else None."""
    if index >= len(text):
        return None
    newline = text.find("\n", index)
    line_end = len(text) if newline < 0 else newline
    if text[index:line_end].strip() != "":
        return None
    return len(text) if newline < 0 else newline + 1


def previous_line_blank(text: str, index: int) -> bool:
    if index == 0:
        return True
    line_start = text.rfind("\n", 0, index - 1) + 1
    return text[line_start : index - 1].strip() == ""


def absorb_blank_line(text: str, cut: Cut) -> None:
    """Keep a removed standalone block from leaving two blank lines in a row."""
    if not cut.whole_lines or not previous_line_blank(text, cut.start):
        return
    blank_end = blank_line_at(text, cut.end)
    if blank_end is not None:
        cut.end = blank_end


def strip_text(text: str) -> tuple[str, int]:
    """Remove every non-mandatory comment; returns the new text and the count."""
    groups = find_violations(text)
    cuts = merge_whole_line_cuts([plan_cut(text, group) for group in groups])
    pieces: list[str] = []
    cursor = 0
    for cut in cuts:
        absorb_blank_line(text, cut)
        pieces.append(text[cursor : cut.start])
        pieces.append(cut.replacement)
        cursor = cut.end
    pieces.append(text[cursor:])
    return "".join(pieces), len(groups)


def is_skipped(relpath: str) -> bool:
    parts = relpath.split("/")
    if any(part in SKIPPED_COMPONENTS for part in parts):
        return True
    return any(relpath.startswith(prefix) for prefix in SKIPPED_PREFIXES)


def relative_name(path: Path, root: Path) -> str:
    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return path.as_posix()


def resolve_targets(root: Path, paths: list[str]) -> list[Path]:
    """Defaults live under `root`; explicit paths try `root` first, then the cwd."""
    if not paths:
        return [root / name for name in DEFAULT_DIRS if (root / name).exists()]
    targets: list[Path] = []
    for raw in paths:
        candidate = Path(raw)
        options = [candidate] if candidate.is_absolute() else [root / candidate, candidate]
        existing = [option for option in options if option.exists()]
        if not existing:
            raise FileNotFoundError(f"no such path: {raw}")
        targets.append(existing[0])
    return targets


def collect_rust_files(root: Path, paths: list[str]) -> list[tuple[Path, str]]:
    found: dict[str, Path] = {}
    for target in resolve_targets(root, paths):
        files = [target] if target.is_file() else sorted(target.rglob("*.rs"))
        for file in files:
            name = relative_name(file, root)
            if file.suffix == ".rs" and not is_skipped(name):
                found[name] = file
    return [(path, name) for name, path in sorted(found.items())]


def read_source(path: Path, name: str) -> str:
    try:
        return path.read_bytes().decode("utf-8")
    except UnicodeDecodeError as error:
        raise ValueError(f"{name}: not valid UTF-8 ({error})") from error


def analyze(path: Path, name: str) -> tuple[str, list[Group]]:
    text = read_source(path, name)
    try:
        return text, find_violations(text)
    except LexError as error:
        raise ValueError(f"{name}: {error}") from error


def run_check(root: Path, paths: list[str]) -> int:
    files = collect_rust_files(root, paths)
    lines: list[str] = []
    flagged_files = 0
    for path, name in files:
        _text, violations = analyze(path, name)
        flagged_files += 1 if violations else 0
        lines.extend(f"{name}:{group.line}: non-mandatory comment" for group in violations)
    if not lines:
        print(f"comment policy: {len(files)} Rust file(s) clean")
        return 0
    print(
        f"comment policy: {len(lines)} non-mandatory comment(s) in {flagged_files} file(s); "
        "keep only doc comments, `// SAFETY:` blocks and engine/content provenance "
        "(tag or file:line citation), or run with --strip"
    )
    print("\n".join(lines))
    return 1


def run_strip(root: Path, paths: list[str]) -> int:
    files_changed = 0
    comments_removed = 0
    for path, name in collect_rust_files(root, paths):
        text, _violations = analyze(path, name)
        stripped, count = strip_text(text)
        if count:
            path.write_bytes(stripped.encode("utf-8"))
            files_changed += 1
            comments_removed += count
    print(f"comment policy: stripped {comments_removed} comment(s) from {files_changed} file(s)")
    return 0


# ------------------------------------------------------------------ self-test


def violation_lines(source: str) -> list[int]:
    return [group.line for group in find_violations(source)]


class LexerTests(unittest.TestCase):
    def test_comment_markers_inside_literals_are_not_comments(self) -> None:
        source = (
            'let a = "// not";\n'
            'let b = "/* not */";\n'
            'let c = b"// not";\n'
            'let d = c"// not";\n'
            'let e = r"// not";\n'
            'let f = r#"// "quoted" /* not"#;\n'
            'let g = br#"// not"#;\n'
            'let h = cr##"// "# not"##;\n'
            "let i = '/';\n"
            "let j = '\\'';\n"
            "let k = b'/';\n"
            "fn l<'a>(x: &'a str) -> &'a str { x }\n"
            'let m = "esc \\" // still string";\n'
            'let n = "multi\nline // still string\n";\n'
        )
        self.assertEqual(scan_comments(source), [])

    def test_comment_after_literals_is_found(self) -> None:
        source = 'let a = "x"; // real\nlet b = \'/\'; // real\nlet c = r#"y"#; // real\n'
        self.assertEqual(violation_lines(source), [1, 2, 3])

    def test_lifetime_does_not_swallow_following_comment(self) -> None:
        source = "fn f<'a>(x: &'a str) {} // trailing\n"
        self.assertEqual(violation_lines(source), [1])

    def test_nested_block_comments(self) -> None:
        source = "/* a /* b */ still comment */ let x = 1; // after\n"
        comments = scan_comments(source)
        self.assertEqual([comment.text for comment in comments][0], "/* a /* b */ still comment */")
        self.assertEqual(len(comments), 2)
        self.assertEqual(violation_lines(source), [1, 1])

    def test_unterminated_block_comment_is_an_error(self) -> None:
        with self.assertRaises(LexError):
            scan_comments("/* open\n")

    def test_crlf_line_comment_excludes_carriage_return(self) -> None:
        comments = scan_comments("let a = 1; // x\r\nlet b = 2;\r\n")
        self.assertEqual(comments[0].text, "// x")


class DocTests(unittest.TestCase):
    def test_doc_comments_are_allowed(self) -> None:
        source = (
            "/// doc\n//! inner\n/** block doc */\n/*! inner block */\n"
            "/**\n * multi\n */\nfn f() {}\n"
        )
        self.assertEqual(violation_lines(source), [])

    def test_four_slashes_is_not_doc(self) -> None:
        self.assertEqual(violation_lines("//// banner\n"), [1])

    def test_empty_and_triple_star_block_are_not_doc(self) -> None:
        self.assertEqual(violation_lines("/**/\n"), [1])
        self.assertEqual(violation_lines("/*** banner ***/\n"), [1])

    def test_doc_marker_in_string_is_not_a_comment(self) -> None:
        self.assertEqual(violation_lines('let s = "/// x";\n'), [])


class MandatoryTests(unittest.TestCase):
    def test_safety_block_with_continuations(self) -> None:
        source = (
            "// SAFETY: the pointer is valid\n"
            "// because the caller checked it\n"
            "// and holds the lock.\n"
            "unsafe { f() }\n"
        )
        self.assertEqual(violation_lines(source), [])

    def test_safety_block_ends_at_blank_line(self) -> None:
        source = "// SAFETY: ok\n\n// narration\nfn f() {}\n"
        self.assertEqual(violation_lines(source), [3])

    def test_narration_directly_above_safety_is_flagged_alone(self) -> None:
        source = "// narrate\n// SAFETY: ok\nunsafe { f() }\n"
        self.assertEqual(violation_lines(source), [1])

    def test_explicit_tags(self) -> None:
        for tag in TAGS:
            with self.subTest(tag=tag):
                self.assertEqual(violation_lines(f"// {tag}: reason\nfn f() {{}}\n"), [])
        self.assertEqual(violation_lines("// TODO: later\n"), [1])
        self.assertEqual(violation_lines("// safety: lowercase\n"), [1])

    def test_engine_file_line_citations(self) -> None:
        for citation in (
            "PlayerOps.ts:448-452",
            "ClientGameProtRepository.ts:108-172",
            "foo.rs2:12",
            "Bar.java:9",
            "x.cs2:1",
            "mod.mjs:3",
        ):
            with self.subTest(citation=citation):
                self.assertEqual(violation_lines(f"// per {citation}\nfn f() {{}}\n"), [])

    def test_citation_in_second_line_of_block(self) -> None:
        source = "// the delay follows the script\n// Player.ts:10 resets it\nfn f() {}\n"
        self.assertEqual(violation_lines(source), [])

    def test_path_references(self) -> None:
        for reference in ("engine/src/x", "content/scripts", "src/lostcity/x", "rs2b0t tests"):
            with self.subTest(reference=reference):
                self.assertEqual(violation_lines(f"// see {reference}\n"), [])
        self.assertEqual(violation_lines("// see vendor/fr-client-rust/src\n"), [])

    def test_file_name_without_line_number_is_not_a_citation(self) -> None:
        self.assertEqual(violation_lines("// see Player.ts for details\n"), [1])

    def test_mandatory_block_comment(self) -> None:
        self.assertEqual(violation_lines("/* SAFETY: ok */\nfn f() {}\n"), [])
        self.assertEqual(violation_lines("/*\n * ENGINE: x\n */\nfn f() {}\n"), [])
        self.assertEqual(violation_lines("/* Player.ts:3 */\nfn f() {}\n"), [])

    def test_trailing_mandatory_comment(self) -> None:
        self.assertEqual(violation_lines("let x = 1; // ENGINE: tick order\n"), [])
        self.assertEqual(violation_lines("let x = f(); // Foo.ts:12\n"), [])


class DisallowedTests(unittest.TestCase):
    def test_narrating_standalone_and_trailing(self) -> None:
        source = "// narrate\nlet x = 1; // trailing\n// more\n// lines\nfn f() {}\n"
        self.assertEqual(violation_lines(source), [1, 2, 3])

    def test_banner_and_inline_block(self) -> None:
        source = "// ---------- section ----------\nlet x = /* inline */ 1;\n/* banner */\n"
        self.assertEqual(violation_lines(source), [1, 2, 3])

    def test_dead_code_and_untagged_todo(self) -> None:
        source = "// let x = 1;\n// TODO fix\n"
        self.assertEqual(violation_lines(source), [1])

    def test_multiline_block_comment_reports_start_line(self) -> None:
        self.assertEqual(violation_lines("fn f() {}\n/*\n narration\n*/\n"), [2])


class StripTests(unittest.TestCase):
    def strip(self, source: str) -> str:
        stripped, _ = strip_text(source)
        self.assertEqual(find_violations(stripped), [])
        self.assertEqual(strip_text(stripped), (stripped, 0))
        return stripped

    def test_standalone_lines_are_removed_cleanly(self) -> None:
        source = "fn a() {}\n\n// narrate\n// more\n\nfn b() {}\n"
        self.assertEqual(self.strip(source), "fn a() {}\n\nfn b() {}\n")

    def test_comment_directly_above_code(self) -> None:
        self.assertEqual(self.strip("// narrate\nfn a() {}\n"), "fn a() {}\n")

    def test_trailing_comment_keeps_code_and_newline(self) -> None:
        self.assertEqual(self.strip("let x = 1; // why\nlet y = 2;\n"), "let x = 1;\nlet y = 2;\n")
        self.assertEqual(self.strip("let x = 1;   // why"), "let x = 1;")

    def test_inline_block_comment_does_not_glue_tokens_or_double_space(self) -> None:
        self.assertEqual(self.strip("let x = /* a */ 1;\n"), "let x = 1;\n")
        self.assertEqual(self.strip("let/* a */x = 1;\n"), "let x = 1;\n")

    def test_multiline_block_comment_removed(self) -> None:
        source = "fn a() {}\n/*\n * banner\n */\nfn b() {}\n"
        self.assertEqual(self.strip(source), "fn a() {}\nfn b() {}\n")

    def test_mandatory_and_doc_comments_survive_verbatim(self) -> None:
        source = (
            "//! crate doc\n"
            "// narrate\n"
            "/// doc\n"
            "fn a() {\n"
            "    // SAFETY: valid\n"
            "    // for the call\n"
            "    unsafe { f() } // trailing\n"
            "    let n = 1; // Foo.ts:9\n"
            "}\n"
        )
        expected = (
            "//! crate doc\n"
            "/// doc\n"
            "fn a() {\n"
            "    // SAFETY: valid\n"
            "    // for the call\n"
            "    unsafe { f() }\n"
            "    let n = 1; // Foo.ts:9\n"
            "}\n"
        )
        self.assertEqual(self.strip(source), expected)

    def test_strings_with_comment_markers_untouched(self) -> None:
        source = 'let a = "// keep"; // drop\nlet b = r#"/* keep */"#;\n'
        self.assertEqual(self.strip(source), 'let a = "// keep";\nlet b = r#"/* keep */"#;\n')

    def test_no_double_blank_lines_and_no_leading_blank(self) -> None:
        self.assertEqual(self.strip("// a\n\nfn a() {}\n"), "fn a() {}\n")
        self.assertEqual(self.strip("fn a() {}\n\n// n\n\nfn b() {}\n"), "fn a() {}\n\nfn b() {}\n")

    def test_crlf_preserved(self) -> None:
        self.assertEqual(self.strip("// n\r\nlet x = 1; // t\r\n"), "let x = 1;\r\n")

    def test_adjacent_line_and_block_comment_groups(self) -> None:
        source = "fn a() {}\n\n// one\n/* two */\n\nfn b() {}\n"
        self.assertEqual(self.strip(source), "fn a() {}\n\nfn b() {}\n")


class CliTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
        silence = contextlib.redirect_stdout(io.StringIO())
        silence.__enter__()
        self.addCleanup(silence.__exit__, None, None, None)

    def write(self, relpath: str, text: str) -> Path:
        path = self.root / relpath
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="")
        return path

    def test_check_then_strip_then_check(self) -> None:
        bad = "// narrate\nfn a() {} // t\n// SAFETY: ok\nfn b() {}\n"
        path = self.write("crates/a/src/lib.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        self.assertEqual(run_strip(self.root, []), 0)
        self.assertEqual(run_check(self.root, []), 0)
        self.assertEqual(path.read_text(encoding="utf-8"), "fn a() {}\n// SAFETY: ok\nfn b() {}\n")

    def test_skipped_directories_and_explicit_paths(self) -> None:
        bad = "// narrate\nfn a() {}\n"
        self.write("vendor/x/src/lib.rs", bad)
        self.write("crates/a/target/x.rs", bad)
        self.write("crates/script-js/schema/generated/g.rs", bad)
        self.write("crates/script-js/tests/upstream/u.rs", bad)
        self.write("crates/a/src/notes.txt", bad)
        self.write("other/o.rs", bad)
        self.assertEqual(run_check(self.root, []), 0)
        self.write("tools/t/src/main.rs", bad)
        self.assertEqual(run_check(self.root, []), 1)
        self.assertEqual(run_check(self.root, ["crates"]), 0)
        self.assertEqual(run_check(self.root, ["other"]), 1)

    def test_missing_explicit_path_is_an_error(self) -> None:
        with self.assertRaises(FileNotFoundError):
            collect_rust_files(self.root, ["nowhere"])


def self_test() -> int:
    suite = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
    result = unittest.TextTestRunner(verbosity=1).run(suite)
    return 0 if result.wasSuccessful() else 1


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    parser.add_argument("--strip", action="store_true", help="remove non-mandatory comments")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("paths", nargs="*", metavar="PATH")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    try:
        runner = run_strip if args.strip else run_check
        return runner(args.root, args.paths)
    except (OSError, ValueError) as error:
        sys.stderr.write(f"comment_policy: {error}\n")
        return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
