#!/usr/bin/env python3
"""Docs checker: apply the writing rules to the pages in this repository.

Scans the Markdown pages that `git ls-files` tracks, reports findings as
`path:line: <id>: <message>`, and compares the per-`(path, id)` counts with
`baseline.json`. Rules live in `docs/dev/writing-docs.md`.

  python3 -B tools/docs-check/docs_check.py            # check, exit 1 on growth
  python3 -B tools/docs-check/docs_check.py --update   # rebaseline, exit 0
  python3 -B tools/docs-check/docs_check.py --root DIR # check another checkout

Exit status: 0 when no (path, id) count is above its baseline, 1 when one is,
2 on a setup error. Warnings never change the exit status and are never
written to the baseline.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import urllib.parse
from collections import Counter
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_BASELINE = SCRIPT_DIR / "baseline.json"

STYLE_PREFIXES = ("docs/manual/", "docs/reference/", "docs/scripting/")
LINK_EXCLUDED_PREFIX = "docs/superpowers/"
DECISION_RECORD_PREFIXES = ("docs/adr/", "docs/decisions/")

SENTENCE_LIMIT = 30
PARAGRAPH_LIMIT = 80
CELL_SENTENCE_LIMIT = 2
TABLE_COLUMN_LIMIT = 6
PAGE_WORD_LIMIT = 800
SECTION_WORD_LIMIT = 400
FILE_LINE_LIMIT = 1000

# A lookup page, not a how-to page: its length is its content.
PAGE_WORDS_EXEMPT_PAGES = ("docs/manual/glossary.md",)
PAGE_WORDS_EXEMPT_HEADINGS = ("troubleshooting", "requirements", "when something goes wrong")

LINK_RE = re.compile(r"!?\[([^\[\]\n]*)\]\(([^()\n]*)\)")
HEADING_RE = re.compile(r"^ {0,3}(#{1,6})(?:\s+(.*?))?\s*$")
LIST_MARKER_RE = re.compile(r"^\s*(?:[-*+]|\d+\.)\s")
FENCE_OPEN_RE = re.compile(r"^\s*(`{3,}|~{3,})")
CITATION_RE = re.compile(r"[\w./-]+\.(?:rs|ts|js|py|toml|json|sh):\d+")
RS_WORD_RE = re.compile(r"(?<![\w./-])[\w./-]*\.rs\b")
CRATE_CODE_RE = re.compile(r"(?<![\w-])(?:frontend-core|nav-executor)(?![\w-])")
DOUBLE_COLON_RE = re.compile(re.escape("::"))
CRATES_PATH_RE = re.compile(re.escape("crates/"))
VERSION_FROM_RE = re.compile(r"\bfrom \d+\.\d+(?:\.\d+)*\b", re.IGNORECASE)
BANNED_PHRASES = ("fails closed", "best-effort", "best effort", "honest", "no longer", "was removed")
BOLD_RE = re.compile(r"\*\*[^*\n]+\*\*")
WORD_BEFORE = r"(?<![A-Za-z0-9_])"
WORD_AFTER = r"(?![A-Za-z0-9_])"
OPERATOR_APPENDAGE_RE = re.compile(r"\(operator \d{4}-\d{2}-\d{2}")
NOW_RE = re.compile(WORD_BEFORE + "now" + WORD_AFTER, re.IGNORECASE)
FAIRYRING_CITATION_RE = re.compile(r"\.fairyring\.rs:\d+$", re.IGNORECASE)
FAIRYRING_RS_RE = re.compile(r"\.fairyring\.rs$", re.IGNORECASE)
# Banned-phrase patterns are precompiled once; the scan reuses them per line.
BANNED_PHRASE_RES = tuple(
    re.compile(WORD_BEFORE + re.escape(phrase) + WORD_AFTER, re.IGNORECASE)
    for phrase in BANNED_PHRASES
)

# Banned-phrase patterns plus the version regex, prebuilt once for the scan.
BANNED_SOURCES = [(pattern, None, None) for pattern in BANNED_PHRASE_RES] + [(VERSION_FROM_RE, None, None)]
INTERNAL_SOURCES = (
    (CITATION_RE, None, FAIRYRING_CITATION_RE),
    (RS_WORD_RE, None, FAIRYRING_RS_RE),
    (DOUBLE_COLON_RE, "::", None),
    (CRATES_PATH_RE, "crates/", None),
)


class SetupError(Exception):
    """A condition the checker cannot evaluate: no repository, unreadable file."""


def _mark_head_and_fences(lines: list[str], ignored: list[bool]) -> None:
    """Blank YAML front matter between `---` lines, else fenced code blocks."""
    count = len(lines)
    if count and lines[0].strip() == "---":
        close = next((i for i in range(1, count) if lines[i].strip() == "---"), -1)
        if close != -1:
            ignored[: close + 1] = [True] * (close + 1)
    index = 0
    while index < count:
        match = None if ignored[index] else FENCE_OPEN_RE.match(lines[index])
        if not match:
            index += 1
            continue
        fence = match.group(1)
        closing = re.compile(r"^\s*" + re.escape(fence[0]) + "{" + str(len(fence)) + r",}\s*$")
        end = index + 1
        while end < count and not closing.match(lines[end]):
            end += 1
        end = min(end, count - 1)
        for mark in range(index, end + 1):
            ignored[mark] = True
        index = end + 1


def _blank_line_comments(line: str, in_comment: bool) -> tuple[str, bool]:
    """Blank comment text in one line; return it and whether a comment runs on."""
    pieces: list[str] = []
    position = 0
    while position < len(line):
        if not in_comment:
            start = line.find("<!--", position)
            if start == -1:
                pieces.append(line[position:])
                return "".join(pieces), False
            pieces.append(line[position:start] + " " * 4)
            position = start + 4
            in_comment = True
            continue
        close = line.find("-->", position)
        end = len(line) if close == -1 else close + 3
        pieces.append(" " * (end - position))
        position = end
        in_comment = close == -1
        if in_comment:
            return "".join(pieces), True
    return "".join(pieces), in_comment


def _blank_html_comments(lines: list[str], ignored: list[bool]) -> list[str]:
    """Replace HTML comments with spaces; ignored lines become empty."""
    visible: list[str] = []
    in_comment = False
    for index, line in enumerate(lines):
        if ignored[index]:
            visible.append("")
        elif not in_comment and "<!--" not in line:
            visible.append(line)
        else:
            line, in_comment = _blank_line_comments(line, in_comment)
            visible.append(line)
    return visible


def mark_ignored(lines: list[str]) -> list[str]:
    """Return `lines` with fenced code, HTML comments and front matter blanked.

    Line numbers and character offsets are preserved, so callers can map a
    match back to the source line.
    """
    ignored = [False] * len(lines)
    _mark_head_and_fences(lines, ignored)
    return _blank_html_comments(lines, ignored)


def heading_text(line: str) -> str | None:
    """Return the heading text of an ATX heading line, or None."""
    match = HEADING_RE.match(line)
    if not match:
        return None
    text = match.group(2) or ""
    text = re.sub(r"\s*#+\s*$", "", text)
    return text.strip()


def code_spans(text: str) -> list[tuple[int, int]]:
    """Return (start, end) pairs for inline code spans, delimiters included."""
    spans: list[tuple[int, int]] = []
    index = 0
    length = len(text)
    while index < length:
        if text[index] != "`":
            index += 1
            continue
        run_end = index
        while run_end < length and text[run_end] == "`":
            run_end += 1
        run = run_end - index
        scan = run_end
        close_end = -1
        while scan < length:
            if text[scan] != "`":
                scan += 1
                continue
            candidate = scan
            while candidate < length and text[candidate] == "`":
                candidate += 1
            if candidate - scan == run:
                close_end = candidate
                break
            scan = candidate
        if close_end == -1:
            index = run_end
            continue
        spans.append((index, close_end))
        index = close_end
    return spans


def normalize_for_counting(text: str) -> str:
    """Keep link text, reduce each code span to one word, keep the length."""
    chars = list(text)
    spans = code_spans(text)
    for start, end in spans:
        chars[start:end] = "x" + " " * (end - start - 1)
    masked = "".join(chars)
    pieces: list[str] = []
    position = 0
    for match in LINK_RE.finditer(masked):
        pieces.append(masked[position : match.start()])
        label = match.group(1)[: match.end() - match.start()]
        pieces.append(label + " " * (match.end() - match.start() - len(label)))
        position = match.end()
    pieces.append(masked[position:])
    return "".join(pieces)


def table_cells(row: str) -> list[str]:
    stripped = row.strip()
    if stripped.startswith("|"):
        stripped = stripped[1:]
    if stripped.endswith("|"):
        stripped = stripped[:-1]
    return stripped.split("|")


def is_separator_row(row: str) -> bool:
    cells = [cell.strip() for cell in table_cells(row)]
    filled = [cell for cell in cells if cell]
    if not filled:
        return False
    return all(re.fullmatch(r":?-{1,}:?", cell) for cell in filled)


def _masked(line: str, links: bool) -> str:
    """Blank code spans, and link targets when `links`, keeping offsets."""
    chars = list(line)
    for start, end in code_spans(line):
        for position in range(start, end):
            chars[position] = " "
    if links:
        for match in LINK_RE.finditer(line):
            for position in range(match.start(2) - 1, match.end(2) + 1):
                chars[position] = " "
    return "".join(chars)


def _table_row_blocks(visible: list[str]):
    """Yield (start index, line indexes) for each run of table rows."""
    index = 0
    count = len(visible)
    while index < count:
        if not visible[index].strip().startswith("|"):
            index += 1
            continue
        start = index
        while index < count and visible[index].strip().startswith("|"):
            index += 1
        yield start, list(range(start, index))


def _occupied_hits(line: str, sources) -> list[tuple[int, str]]:
    """(offset, label) for the first match of each non-overlapping span.

    `sources` is an iterable of (pattern, label, skip) triples; a None label
    uses the matched text and a None skip keeps every match. Matches are
    visited in order, and a match overlapping an already occupied span is
    skipped.
    """
    occupied: list[tuple[int, int]] = []
    hits: list[tuple[int, str]] = []
    for pattern, label, skip in sources:
        for match in pattern.finditer(line):
            if any(start <= match.start() < end for start, end in occupied):
                continue
            token = match.group(0)
            if skip is not None and skip.search(token):
                continue
            occupied.append(match.span())
            hits.append((match.start(), label if label is not None else token))
    return hits


def glossary_entries(root: Path, rel: str) -> list[str]:
    """Read the "Do not use" column of every table in the glossary."""
    try:
        doc = Doc(root, rel)
    except SetupError:
        return []
    found: list[str] = []
    for _, indexes in _table_row_blocks(doc.visible):
        rows = [doc.visible[index] for index in indexes]
        header = [cell.strip() for cell in table_cells(rows[0])]
        if "Do not use" not in header:
            continue
        column = header.index("Do not use")
        for row in rows[1:]:
            cells = table_cells(row)
            if is_separator_row(row) or column >= len(cells):
                continue
            found.extend(part.strip() for part in cells[column].split(","))
    seen: set[str] = set()
    entries: list[str] = []
    for entry in found:
        if entry and entry not in seen:
            seen.add(entry)
            entries.append(entry)
    return entries


def _sentence_spans(normalized: str):
    """Yield (start, end) offsets of each non-empty sentence in normalized text."""
    starts = [0]
    for match in re.finditer(r"[.!?]\s+", normalized):
        starts.append(match.end())
    for position, start in enumerate(starts):
        end = starts[position + 1] if position + 1 < len(starts) else len(normalized)
        if normalized[start:end].strip():
            yield start, end


def _path_exists(candidate: Path) -> bool:
    """True when candidate exists, treating an OSError as not-exists."""
    try:
        return candidate.exists()
    except OSError:
        return False


def _flush_paragraph(paragraphs: list[list[int]], current: list[int]) -> None:
    """Append a copy of current to paragraphs and empty it in place."""
    if current:
        paragraphs.append(list(current))
        current.clear()


class Doc:
    """One tracked Markdown file, with ignored text blanked out."""

    def __init__(self, root: Path, rel: str):
        self.root = root
        self.rel = rel
        self.path = root / rel
        try:
            self.text = self.path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as exc:
            raise SetupError(f"{rel}: cannot read ({exc})") from exc
        self.lines = self.text.split("\n")
        if self.lines and self.lines[-1] == "":
            self.lines.pop()
        self.visible = mark_ignored(self.lines)
        self.headings: list[tuple[int, str]] = [
            (index + 1, text) for index, line in enumerate(self.visible) if (text := heading_text(line)) is not None
        ]
        self.slugs: dict[str, int] = {}
        used: dict[str, int] = {}
        for _, text in self.headings:
            # GitHub's heading slug: lowercase, keep letters/digits/space/-/_, spaces to -.
            base = "".join(
                char for char in text.lower() if char.isalpha() or char.isdigit() or char in " -_"
            ).replace(" ", "-")
            candidate = base
            if base in used:
                number = used[base] + 1
                while f"{base}-{number}" in used:
                    number += 1
                used[base] = number
                candidate = f"{base}-{number}"
            used[candidate] = 0
            self.slugs[candidate] = 1


class Checker:
    def __init__(self, root: Path, tracked: list[str]):
        self.root = root
        self.tracked = tracked
        self.link_files = sorted(
            rel
            for rel in tracked
            if rel.endswith(".md")
            and (
                "/" not in rel
                or (rel.startswith("docs/") and not rel.startswith(LINK_EXCLUDED_PREFIX))
            )
        )
        self.style_files = sorted(
            rel
            for rel in tracked
            if rel.endswith(".md") and rel.startswith(STYLE_PREFIXES)
        )
        self.appendage_files = sorted(
            rel
            for rel in self.link_files
            if rel.startswith("docs/") and not rel.startswith(DECISION_RECORD_PREFIXES)
        )
        self.findings: list[tuple[str, int, str, str]] = []
        self.warnings: list[tuple[str, int, str, str]] = []
        self._docs: dict[str, Doc] = {}
        self._slug_sets: dict[Path, set[str]] = {}

    def doc(self, rel: str) -> Doc:
        if rel not in self._docs:
            self._docs[rel] = Doc(self.root, rel)
        return self._docs[rel]

    def add(self, rel: str, line: int, rule: str, message: str) -> None:
        self.findings.append((rel, line, rule, message))

    def warn(self, rel: str, line: int, rule: str, message: str) -> None:
        self.warnings.append((rel, line, rule, message))

    # -- rules ---------------------------------------------------------

    def check_links(self, rel: str) -> None:
        doc = self.doc(rel)
        for index, line in enumerate(doc.visible):
            if not line:
                continue
            masked = _masked(line, False)
            for match in LINK_RE.finditer(masked):
                raw = match.group(2).strip()
                destination = raw[1 : raw.index(">")] if raw.startswith("<") and ">" in raw else (raw.split()[0] if raw else "")
                if not destination or destination.lower().startswith(("http://", "https://", "mailto:")):
                    continue
                number = index + 1
                if destination.startswith("#"):
                    self.check_anchor(rel, doc, number, doc.path, destination[1:])
                    continue
                path_part, _, anchor = destination.partition("#")
                if not path_part:
                    self.check_anchor(rel, doc, number, doc.path, anchor)
                    continue
                candidate = Path(str(doc.path.parent / urllib.parse.unquote(path_part)))
                if not _path_exists(candidate):
                    self.add(rel, number, "link-missing", f"link target not found: {destination}")
                    continue
                if anchor and candidate.suffix.lower() == ".md" and candidate.is_file():
                    self.check_anchor(rel, doc, number, candidate, anchor)

    def check_anchor(self, rel: str, doc: Doc, line: int, target: Path, anchor: str) -> None:
        if not anchor:
            return
        try:
            resolved = target.resolve()
        except OSError:
            resolved = target
        if resolved != doc.path.resolve() and resolved not in self._slug_sets:
            try:
                self._slug_sets[resolved] = set(Doc(self.root, str(resolved)).slugs)
            except SetupError:
                self._slug_sets[resolved] = set()
        slugs = doc.slugs if resolved == doc.path.resolve() else self._slug_sets[resolved]
        if anchor not in slugs:
            self.add(rel, line, "anchor-missing", f"no heading with anchor #{anchor} in {target.name}")

    def check_prose(self, rel: str) -> None:
        doc = self.doc(rel)
        paragraphs: list[list[int]] = []
        current: list[int] = []
        for index, line in enumerate(doc.visible):
            stripped = line.strip()
            if not stripped or heading_text(line) is not None or stripped.startswith("|"):
                _flush_paragraph(paragraphs, current)
                continue
            if LIST_MARKER_RE.match(line):
                _flush_paragraph(paragraphs, current)
            current.append(index)
        _flush_paragraph(paragraphs, current)
        for lines in paragraphs:
            pieces: list[str] = []
            line_map: list[int] = []
            for idx in lines:
                if pieces:
                    pieces.append(" ")
                    line_map.append(idx + 1)
                pieces.append(doc.visible[idx])
                line_map.extend([idx + 1] * len(doc.visible[idx]))
            text = "".join(pieces)
            normalized = normalize_for_counting(text)
            words = sum(1 for token in normalized.split() if any(c.isalnum() for c in token))
            if words > PARAGRAPH_LIMIT:
                self.add(rel, lines[0] + 1, "paragraph-words", f"paragraph has {words} words (limit {PARAGRAPH_LIMIT})")
            self._check_paragraph_sentences(rel, normalized, line_map)

    def _check_paragraph_sentences(self, rel: str, normalized: str, line_map: list[int]) -> None:
        for start, end in _sentence_spans(normalized):
            words = sum(1 for token in normalized[start:end].split() if any(c.isalnum() for c in token))
            if words > SENTENCE_LIMIT:
                line = 1 if not line_map else (line_map[-1] if start >= len(line_map) else line_map[start])
                self.add(rel, line, "sentence-words", f"sentence has {words} words (limit {SENTENCE_LIMIT})")

    def check_tables(self, rel: str) -> None:
        doc = self.doc(rel)
        for _, indexes in _table_row_blocks(doc.visible):
            for position, row_index in enumerate(indexes):
                row = doc.visible[row_index]
                number = row_index + 1
                cells = table_cells(row)
                if len(cells) > TABLE_COLUMN_LIMIT:
                    self.add(rel, number, "table-columns", f"table row has {len(cells)} cells (limit {TABLE_COLUMN_LIMIT})")
                if position == 0 or is_separator_row(row):
                    continue
                violations = [
                    (cell_index + 1, count)
                    for cell_index, cell in enumerate(cells)
                    if (count := sum(1 for _ in _sentence_spans(normalize_for_counting(cell)))) > CELL_SENTENCE_LIMIT
                ]
                for cell_number, count_sentences in violations:
                    self.add(rel, number, "cell-sentences", f"table cell {cell_number} has {count_sentences} sentences (limit {CELL_SENTENCE_LIMIT})")

    def check_line_patterns(self, rel: str) -> None:
        doc = self.doc(rel)
        manual = rel.startswith("docs/manual/")
        for index, line in enumerate(doc.visible):
            if not line.strip():
                continue
            number = index + 1
            for _, message in sorted(_occupied_hits(line, INTERNAL_SOURCES)):
                self.add(rel, number, "internal-name", f"internal name: {message}")
            for start, end in code_spans(line):
                for match in CRATE_CODE_RE.finditer(line[start:end]):
                    self.add(rel, number, "internal-name", f"internal name: {match.group(0)}")
            if manual:
                for _, phrase in sorted(_occupied_hits(line, BANNED_SOURCES)):
                    self.add(rel, number, "banned-phrase", f'banned phrase: "{phrase}"')

    def check_page_words(self, rel: str) -> None:
        doc = self.doc(rel)
        if rel in PAGE_WORDS_EXEMPT_PAGES:
            return
        for _, text in doc.headings:
            if any(phrase in text.lower() for phrase in PAGE_WORDS_EXEMPT_HEADINGS):
                return
        words = 0
        for line in doc.visible:
            stripped = line.strip()
            if not stripped or HEADING_RE.match(line) or is_separator_row(line):
                continue
            words += sum(1 for token in normalize_for_counting(line).split() if any(c.isalnum() for c in token))
        if words > PAGE_WORD_LIMIT:
            self.add(rel, 1, "page-words", f"page has {words} words (limit {PAGE_WORD_LIMIT})")

    def check_section_words(self, rel: str) -> None:
        doc = self.doc(rel)
        section_line = 1
        words = 0
        for index, line in enumerate(doc.visible):
            if HEADING_RE.match(line):
                if words > SECTION_WORD_LIMIT:
                    self.add(rel, section_line, "section-words", f"section has {words} words of prose (limit {SECTION_WORD_LIMIT})")
                section_line = index + 1
                words = 0
                continue
            stripped = line.strip()
            if not stripped or stripped.startswith("|"):
                continue
            words += sum(1 for token in normalize_for_counting(line).split() if any(c.isalnum() for c in token))
        if words > SECTION_WORD_LIMIT:
            self.add(rel, section_line, "section-words", f"section has {words} words of prose (limit {SECTION_WORD_LIMIT})")

    def check_avoid_words(self, rel: str, entries: list[str], glossary_rel: str) -> None:
        doc = self.doc(rel)
        patterns = [
            (re.compile(WORD_BEFORE + re.escape(entry) + WORD_AFTER, re.IGNORECASE), entry, None)
            for entry in entries
        ] if rel != glossary_rel else []
        for index, line in enumerate(doc.visible):
            stripped = line.strip()
            if not stripped or HEADING_RE.match(line):
                continue
            text = BOLD_RE.sub(lambda match: " " * len(match.group(0)), _masked(line, True))
            for _, entry in sorted(_occupied_hits(text, patterns)):
                self.warn(rel, index + 1, "glossary-avoid", f'glossary avoid: use another word for "{entry}"')
            if rel.startswith("docs/manual/") and not stripped.startswith("|"):
                for _ in NOW_RE.finditer(_masked(line, True)):
                    self.warn(rel, index + 1, "now-word", 'do not write "now"')

    def check_operator_appendage(self, rel: str) -> None:
        doc = self.doc(rel)
        for index, line in enumerate(doc.visible):
            if OPERATOR_APPENDAGE_RE.search(line):
                self.add(rel, index + 1, "operator-appendage", "remove the `(operator <date>` appendage; git history records it")

    # -- driving -------------------------------------------------------

    def run(self) -> None:
        for rel in self.link_files:
            self.check_links(rel)
        for rel in self.appendage_files:
            self.check_operator_appendage(rel)
        glossary_rel = "docs/manual/glossary.md"
        entries = glossary_entries(self.root, glossary_rel)
        for rel in self.style_files:
            self.check_prose(rel)
            self.check_tables(rel)
            self.check_line_patterns(rel)
            if rel.startswith("docs/manual/"):
                self.check_page_words(rel)
            if rel.startswith(("docs/reference/", "docs/scripting/")):
                self.check_section_words(rel)
            if len(self.doc(rel).lines) > FILE_LINE_LIMIT:
                self.add(rel, FILE_LINE_LIMIT + 1, "file-lines", f"file has {len(self.doc(rel).lines)} lines (limit {FILE_LINE_LIMIT})")
            self.check_avoid_words(rel, entries, glossary_rel)


def _git_run(args: list[str], failure: str) -> subprocess.CompletedProcess:
    """Run one git command; a launch failure or non-zero exit is a setup error."""
    try:
        result = subprocess.run(args, capture_output=True, check=False)
    except OSError as exc:
        raise SetupError(f"cannot run git ({exc})") from exc
    if result.returncode != 0:
        raise SetupError(f"{failure}: {result.stderr.decode('utf-8', 'replace').strip()}")
    return result


def _read_baseline(path: Path) -> dict[str, int]:
    """Load the baseline map, or an empty map when the file is absent."""
    if not path.exists():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise SetupError(f"{path}: cannot read baseline ({exc})") from exc
    if not isinstance(data, dict) or not all(
        isinstance(key, str) and isinstance(value, int) for key, value in data.items()
    ):
        raise SetupError(f"{path}: baseline must map string keys to integer counts")
    return data


def _write_baseline(path: Path, counts: dict[str, int]) -> None:
    """Write the baseline map from the current counts."""
    data = {key: counts[key] for key in sorted(counts) if counts[key] > 0}
    path.write_text(json.dumps(data, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")


def _run_check(root: Path | None) -> tuple[list, list, dict[str, int], int]:
    """Run every rule; return (findings, warnings, counts, file count) or raise SetupError."""
    resolved = root.resolve() if root else Path(_git_run(
        ["git", "-C", str(SCRIPT_DIR), "rev-parse", "--show-toplevel"],
        f"cannot find the repository root from {SCRIPT_DIR}",
    ).stdout.decode("utf-8").strip()).resolve()
    listing = _git_run(["git", "-C", str(resolved), "ls-files", "-z"], f"git ls-files failed in {resolved}")
    checker = Checker(
        resolved, [path.decode("utf-8", "surrogateescape") for path in listing.stdout.split(b"\0") if path]
    )
    checker.run()
    findings = sorted(checker.findings, key=lambda item: (item[0], item[1], item[2], item[3]))
    warnings = sorted(checker.warnings, key=lambda item: (item[0], item[1], item[2], item[3]))
    counts = dict(Counter(f"{rel}|{rule}" for rel, _, rule, _ in findings))
    return findings, warnings, counts, len(set(checker.link_files) | set(checker.style_files))

def _diff_baseline(counts: dict[str, int], baseline: dict[str, int]) -> tuple[list, list]:
    """(over, shrink) rows of (path, rule, current, recorded) across both maps."""
    over: list[tuple[str, str, int, int]] = []
    shrink: list[tuple[str, str, int, int]] = []
    for key in sorted(set(counts) | set(baseline)):
        current = counts.get(key, 0)
        recorded = baseline.get(key, 0)
        path, _, rule = key.rpartition("|")
        if current > recorded:
            over.append((path, rule, current, recorded))
        elif current < recorded:
            shrink.append((path, rule, current, recorded))
    return over, shrink


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Apply the documentation writing rules and compare with the baseline.")
    parser.add_argument("--root", type=Path, default=None, help="checkout root (default: this script's repository)")
    parser.add_argument("--update", action="store_true", help="rewrite the baseline from the current counts")
    args = parser.parse_args(argv)
    try:
        findings, warnings, counts, file_count = _run_check(args.root)
        if args.update:
            _write_baseline(DEFAULT_BASELINE, counts)
            baseline: dict[str, int] = {}
        else:
            baseline = _read_baseline(DEFAULT_BASELINE)
    except SetupError as exc:
        print(f"docs-check: error: {exc}", file=sys.stderr)
        return 2

    for rel, line, rule, message in findings + warnings:
        print(f"{rel}:{line}: {rule}: {message}")
    over, shrink = ([], []) if args.update else _diff_baseline(counts, baseline)
    for path, rule, current, recorded in over:
        print(f"over baseline: {path} {rule} {current} > {recorded}")
    for path, rule, current, recorded in shrink:
        print(f"baseline can shrink: {path} {rule} {current} < {recorded}")
    excess = sum(current - recorded for _, _, current, recorded in over)
    print(f"docs-check: {excess} finding(s) over baseline, {len(warnings)} warning(s), {file_count} file(s) checked")
    return 1 if over else 0

if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))