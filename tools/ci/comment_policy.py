#!/usr/bin/env python3
"""Mandatory-only Rust comment policy.

`.kissconfig` sets `comment_removal_enabled = false` because kiss's built-in
comment rule also bans `// SAFETY:` blocks and engine/content provenance
citations. This guard replaces it with the exact 274bot rule for `*.rs`:

Allowed:
  * `//!` and `/*! */` module/crate docs.
  * Outer doc comments (`///`, `/** */`) on `pub`, `pub(crate)`, `pub(super)`,
    or `pub(in ...)` items (any `#[...]` attributes before the item are
    skipped), or when the doc itself carries a mandatory tag or provenance
    citation.
  * A contiguous `//` block or a non-doc `/* */` block that starts with a
    mandatory tag (SAFETY:, ENGINE:, CONTENT:, CLIENT:, ORACLE:, MEASURED:,
    INVARIANT:, FIXTURE:), or cites a source line (`PlayerOps.ts:448-452`)
    or names `engine/`, `content/`, `src/lostcity` or `vendor/fr-client-rust`.
  * `rs2b0t` provenance is only recognised inside `crates/script-js/`; it does
    not exempt a comment elsewhere.

Everything else is flagged:
  * `relpath:line: non-mandatory comment` for `//`/`/* */` prose.
  * `relpath:line: private-doc-comment` for untagged outer doc comments on
    private items, `#[test]` functions, struct fields or enum variants without
    a `pub` prefix, or in files under `tests/`.

Untagged private doc comments are ratcheted by
`tools/ci/comment_policy_private_docs_baseline.json` (a flat map of
`relpath -> max allowed blocks`). Files missing from the baseline allow zero,
so new code cannot introduce masquerading private `///`. Lower the baseline
after cleanup with `--update-baseline`; growth is refused.

    python3 -B tools/ci/comment_policy.py [--root DIR] [PATH...]
    python3 -B tools/ci/comment_policy.py --strip [--root DIR] [PATH...]
    python3 -B tools/ci/comment_policy.py --update-baseline

Uses only Python 3.11+ stdlib. Exits 0 when clean, 1 on violations, 2 on a
setup error.
"""

from __future__ import annotations

import argparse
import bisect
import json
import re
import sys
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
    "crates/client/",
    "crates/script-js/schema/generated/",
    "crates/script-js/tests/upstream/",
)
BASELINE_REL = "tools/ci/comment_policy_private_docs_baseline.json"
SCRIPT_JS_PREFIX = "crates/script-js/"

TAGS = ("SAFETY", "ENGINE", "CONTENT", "CLIENT", "ORACLE", "MEASURED", "INVARIANT", "FIXTURE", "probe")
TAG_RE = re.compile(r"^(?:" + "|".join(TAGS) + r"):")
PROVENANCE_RE = re.compile(
    r"[A-Za-z0-9_.-]+\.(?:ts|rs2|cs2|java|js|mjs|rs):[0-9]+"
    r"|(?<![A-Za-z0-9_])engine/"
    r"|(?<![A-Za-z0-9_])content/"
    r"|src/lostcity"
    r"|vendor/fr-client-rust"
    r"|crates/client/"
)
RS2B0T_RE = re.compile(r"\brs2b0t\b")

# Starts of everything the scanner must react to: comments, quotes, and the
# raw-string prefixes (`r`, `br`, `cr` followed by `#*"`).
TOKEN_RE = re.compile(r"//|/\*|\"|'|(?<![A-Za-z0-9_])(?:br|cr|r)(?=#*\")")
STRING_SPECIAL_RE = re.compile(r"[\\\"]")
BLOCK_EDGE_RE = re.compile(r"/\*|\*/")
IDENT_CHAR_RE = re.compile(r"[A-Za-z0-9_]")

# Outer-doc run scanning: a run is consecutive `///` lines or one `/** */`.
ATTR_LINE_RE = re.compile(r"^[\t ]*#\[")
PUBLIC_FOLLOW_RE = re.compile(r"^(?:pub\b|macro_rules!|impl\b)")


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
    def is_outer_doc(self) -> bool:
        """`///` or `/** */`; `//!`/`/*!` inner docs are exempt."""
        if self.block:
            return self.text.startswith("/**") and not self.text.startswith("/***") and self.text != "/**/"
        return self.text.startswith("///") and not self.text.startswith("////")

    @property
    def body_lines(self) -> list[str]:
        if not self.block:
            body = self.text[3:] if self.text.startswith(("///", "//!")) else self.text[2:]
            return [body.strip()]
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

    def text(self) -> str:
        return "\n".join(line for comment in self.comments for line in comment.body_lines)

    def mandatory_in(self, relpath: str) -> bool:
        """True when the group carries a tag, a citation, or (inside
        `crates/script-js/`) an `rs2b0t` provenance mention."""
        if self.comments[0].starts_with_tag:
            return True
        text = self.text()
        if PROVENANCE_RE.search(text):
            return True
        return relpath.startswith(SCRIPT_JS_PREFIX) and RS2B0T_RE.search(text) is not None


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
        if token == "//":
            end = line_comment_end(text, match.start())
            comments.append(make_comment(text, newlines, False, match.start(), end))
            index = end
        elif token == "/*":
            end = skip_block_comment(text, match.start())
            comments.append(make_comment(text, newlines, True, match.start(), end))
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


def outer_doc_runs(comments: list[Comment]) -> list[list[Comment]]:
    """Consecutive `///` line comments form one run; each `/** */` is its own."""
    runs: list[list[Comment]] = []
    run: list[Comment] | None = None
    for comment in comments:
        if not comment.is_outer_doc:
            run = None
            continue
        if comment.block:
            run = [comment]
            runs.append(run)
            continue
        if run is not None and run[-1].end_line == comment.line - 1:
            run.append(comment)
        else:
            run = [comment]
            runs.append(run)
    return runs


def public_follows(text: str, line: int, occupied: set[int]) -> bool:
    """True when the first code line after doc line `line` opens a public item.

    Attribute lines, comments and blank lines between the doc and the item are
    skipped; `macro_rules!` and `impl` blocks have no visibility of their own
    and count as public.
    """
    lines = text.split("\n")
    index = line
    while index < len(lines):
        raw = lines[index]
        stripped = raw.strip()
        if stripped == "" or (index + 1) in occupied or ATTR_LINE_RE.match(raw):
            index += 1
            continue
        return PUBLIC_FOLLOW_RE.match(stripped) is not None
    return False


from comment_policy_containers import public_member_lines


def scan_private_docs(text: str, relpath: str = "") -> list[Group]:
    """Untagged outer doc comments on private items, `#[test]` functions, or in
    files under `tests/` (where every untagged outer doc is private)."""
    comments = scan_comments(text)
    under_tests = "/tests/" in f"/{relpath}"
    occupied: set[int] = set()
    for comment in comments:
        occupied.update(range(comment.line, comment.end_line + 1))
    member_lines = set() if under_tests else public_member_lines(text, occupied)
    runs = outer_doc_runs(comments)
    flagged: list[Group] = []
    for run in runs:
        group = Group(tuple(run))
        if group.mandatory_in(relpath):
            continue
        end_line = run[-1].end_line
        if under_tests or (
            end_line not in member_lines
            and not public_follows(text, end_line, occupied)
        ):
            flagged.append(group)
    return flagged


def find_violations(text: str, relpath: str = "") -> list[Group]:
    """Every flagged comment in `text`, ordered by source position."""
    comments = scan_comments(text)
    groups = [group for group in group_comments(comments) if not group.mandatory_in(relpath)]
    groups.extend(scan_private_docs(text, relpath))
    groups.sort(key=lambda group: (group.line, group.start))
    return groups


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


def strip_text(text: str, relpath: str = "") -> tuple[str, int]:
    """Remove every flagged comment; returns the new text and the count."""
    groups = find_violations(text, relpath)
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
        return text, find_violations(text, name)
    except LexError as error:
        raise ValueError(f"{name}: {error}") from error


def load_baseline(root: Path) -> dict[str, int]:
    """Read the private-doc ratchet baseline; missing file means zero everywhere."""
    path = root / BASELINE_REL
    if not path.exists():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ValueError(f"cannot read {BASELINE_REL}: {error}") from error
    if not isinstance(data, dict):
        raise ValueError(f"{BASELINE_REL} must be a JSON object mapping relpath -> count")
    baseline: dict[str, int] = {}
    for key, value in data.items():
        if not isinstance(key, str) or not isinstance(value, int) or isinstance(value, bool) or value < 0:
            raise ValueError(f"{BASELINE_REL}: every entry must map relpath -> non-negative integer")
        baseline[key] = value
    return baseline


def private_doc_counts(root: Path) -> dict[str, int]:
    """Per-file untagged private-doc block counts for the ratchet baseline."""
    counts: dict[str, int] = {}
    for path, name in collect_rust_files(root, []):
        text, violations = analyze(path, name)
        private = [group for group in violations if group.comments[0].is_outer_doc]
        if private:
            counts[name] = len(private)
    return counts


def run_check(root: Path, paths: list[str], baseline: dict[str, int] | None = None) -> int:
    if baseline is None:
        baseline = load_baseline(root)
    files = collect_rust_files(root, paths)
    lines: list[str] = []
    non_mandatory = 0
    private_docs = 0
    flagged_files = 0
    for path, name in files:
        _text, violations = analyze(path, name)
        if not violations:
            continue
        non_doc = [group for group in violations if not group.comments[0].is_outer_doc]
        private = [group for group in violations if group.comments[0].is_outer_doc]
        allowed = baseline.get(name, 0)
        if non_doc or len(private) > allowed:
            flagged_files += 1
        for group in non_doc:
            non_mandatory += 1
            lines.append(f"{name}:{group.line}: non-mandatory comment")
        if len(private) > allowed:
            for group in private:
                private_docs += 1
                lines.append(f"{name}:{group.line}: private-doc-comment")
            lines.append(
                f"{name}: {len(private)} private-doc-comment block(s) exceed the "
                f"baseline allowance of {allowed} (ratchet down with --update-baseline)"
            )
    if not lines:
        print(f"comment policy: {len(files)} Rust file(s) clean")
        return 0
    print(
        f"comment policy: {non_mandatory} non-mandatory comment(s) and "
        f"{private_docs} private-doc-comment block(s) in {flagged_files} file(s); "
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
        stripped, count = strip_text(text, name)
        if count:
            path.write_bytes(stripped.encode("utf-8"))
            files_changed += 1
            comments_removed += count
    print(f"comment policy: stripped {comments_removed} comment(s) from {files_changed} file(s)")
    return 0


def run_update_baseline(root: Path) -> int:
    path = root / BASELINE_REL
    previous = load_baseline(root)
    counts = private_doc_counts(root)
    growth = [] if not path.exists() else [
        f"{name}: {count} exceeds the current baseline of {previous.get(name, 0)}"
        for name, count in sorted(counts.items())
        if count > previous.get(name, 0)
    ]
    if growth:
        print(f"comment policy: refusing to raise the baseline; {len(growth)} file(s) grew:")
        print("\n".join(growth))
        return 1
    payload = {name: count for name, count in sorted(counts.items()) if count}
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print(
        f"comment policy: wrote {len(payload)} file(s) to {BASELINE_REL} "
        f"({sum(payload.values())} block(s))"
    )
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    parser.add_argument("--strip", action="store_true", help="remove flagged comments")
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="rewrite the private-doc ratchet baseline to the current counts",
    )
    parser.add_argument("paths", nargs="*", metavar="PATH")
    args = parser.parse_args(argv)
    try:
        if args.update_baseline:
            return run_update_baseline(args.root)
        if args.strip:
            return run_strip(args.root, args.paths)
        return run_check(args.root, args.paths)
    except (OSError, ValueError) as error:
        sys.stderr.write(f"comment_policy: {error}\n")
        return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
