"""Rust public-container member line detection for `tools/ci/comment_policy.py`.

Items inside `pub enum` (variants and struct-variant fields) and directly inside
`pub trait` (associated methods, types, and constants) are public in Rust without
a `pub` keyword and require doc comments under `#![warn(missing_docs)]`.
"""

from __future__ import annotations

import re

PUB_CONTAINER_RE = re.compile(
    r"^[\t ]*pub(?:\([^)]*\))?\s+(?:unsafe\s+)?(enum|trait)\b"
)


def _strip_line_strings_and_comments(line: str) -> str:
    """Drop string/char literals and `//` tails from one line for brace counting."""
    out: list[str] = []
    i = 0
    n = len(line)
    while i < n:
        ch = line[i]
        if ch == "/" and i + 1 < n and line[i + 1] == "/":
            break
        if ch == '"':
            i = _skip_double_quoted(line, i + 1)
            continue
        if ch == "'" and i + 2 < n and (line[i + 1] == "\\" or line[i + 2] == "'"):
            i += 4 if line[i + 1] == "\\" else 3
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _skip_double_quoted(line: str, start: int) -> int:
    i = start
    n = len(line)
    while i < n and line[i] != '"':
        i += 2 if line[i] == "\\" else 1
    return i + 1


def _is_public_member_depth(stack: list[tuple[str, int]], depth: int) -> bool:
    if not stack:
        return False
    kind, base = stack[-1]
    if kind == "enum":
        return depth in (base, base + 1)
    return depth == base


def _pop_closed_containers(stack: list[tuple[str, int]], depth: int) -> None:
    while stack and stack[-1][1] >= depth:
        stack.pop()


def _step_braces(
    code: str,
    depth: int,
    pending: str | None,
    stack: list[tuple[str, int]],
) -> tuple[int, str | None]:
    for ch in code:
        if ch == "{":
            depth += 1
            if pending is not None:
                stack.append((pending, depth))
            pending = None
        elif ch == "}":
            _pop_closed_containers(stack, depth)
            depth = max(0, depth - 1)
        elif ch == ";":
            pending = None
    return depth, pending


def public_member_lines(text: str, occupied: set[int]) -> set[int]:
    """1-based line numbers inside a `pub enum` or directly inside a `pub trait`."""
    public_lines: set[int] = set()
    depth = 0
    pending: str | None = None
    stack: list[tuple[str, int]] = []
    for idx, raw in enumerate(text.split("\n"), start=1):
        if _is_public_member_depth(stack, depth):
            public_lines.add(idx)
        if idx in occupied:
            continue
        code = _strip_line_strings_and_comments(raw)
        if pending is None:
            match = PUB_CONTAINER_RE.match(code)
            if match is not None:
                pending = match.group(1)
        depth, pending = _step_braces(code, depth, pending, stack)
    return public_lines
