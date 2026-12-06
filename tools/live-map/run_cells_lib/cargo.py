"""Cargo test build-key and precompile-command extraction."""
from __future__ import annotations

import collections
import re
import shlex
from pathlib import Path

from run_cells_lib.constants import _CARGO_FLAG_OPTIONS, _CARGO_VALUE_OPTIONS


def _features_from_value(value: str) -> set[str]:
    return {part for part in re.split(r"[\s,]+", value) if part}


def _scan_features(args: list[str], index: int) -> tuple[set[str], int]:
    """Return (features, next_index) for the feature argument at index."""
    argument = args[index]
    if argument in {"-F", "--features"}:
        if index + 1 < len(args):
            return _features_from_value(args[index + 1]), index + 2
        return set(), index + 2
    if argument.startswith("--features="):
        return _features_from_value(argument.split("=", 1)[1]), index + 1
    if argument.startswith("-F") and argument != "-F":
        return _features_from_value(argument[2:]), index + 1
    return set(), index


def _scan_option(args: list[str], index: int, options: list[str]) -> int:
    """Return the next index for the non-feature argument at index."""
    argument = args[index]
    if argument in _CARGO_FLAG_OPTIONS:
        options.append(argument)
        return index + 1
    if argument in _CARGO_VALUE_OPTIONS:
        options.append(argument)
        if index + 1 < len(args):
            options.append(args[index + 1])
        return index + 2
    if argument.startswith("-"):
        options.append(argument)
    return index + 1


def _cargo_test_build_key(args: list[str]) -> tuple[str, ...]:
    options: list[str] = []
    features: set[str] = set()
    index = 0
    while index < len(args):
        if args[index] == "--":
            break
        feature_part, next_index = _scan_features(args, index)
        if next_index != index:
            features.update(feature_part)
            index = next_index
            continue
        index = _scan_option(args, index, options)
    if features:
        options.append("features=" + ",".join(sorted(features)))
    return tuple(options)


def _skip_env_prefix(tokens: list[str]) -> int:
    prefix_index = 0
    while prefix_index < len(tokens) and re.fullmatch(
        r"[A-Za-z_][A-Za-z0-9_]*=.*", tokens[prefix_index]
    ):
        prefix_index += 1
    if prefix_index < len(tokens) and tokens[prefix_index] == "${ISOHOME:?}":
        prefix_index += 1
    return prefix_index


def _skip_nice(tokens: list[str], prefix_index: int) -> int | None:
    if prefix_index >= len(tokens) or tokens[prefix_index] != "nice":
        return prefix_index
    return _skip_nice_value(tokens, prefix_index + 1)


def _skip_nice_value(tokens: list[str], prefix_index: int) -> int | None:
    if prefix_index >= len(tokens):
        return prefix_index
    token = tokens[prefix_index]
    if token == "-n":
        return _skip_nice_number(tokens, prefix_index)
    if token.startswith("-n"):
        if re.fullmatch(r"-n-?\d+", token) is None:
            return None
        return prefix_index + 1
    return prefix_index


def _skip_nice_number(tokens: list[str], prefix_index: int) -> int | None:
    if prefix_index + 1 >= len(tokens) or re.fullmatch(r"-?\d+", tokens[prefix_index + 1]) is None:
        return None
    return prefix_index + 2


def _cargo_test_precompile(command: str) -> tuple[tuple[str, ...], str] | None:
    if any(character in command for character in ";&|<>()'`\n\r"):
        return None
    try:
        tokens = shlex.split(command)
    except ValueError:
        return None
    prefix_index = _skip_env_prefix(tokens)
    prefix_index = _skip_nice(tokens, prefix_index)
    if prefix_index is None or tokens[prefix_index : prefix_index + 2] != ["cargo", "test"]:
        return None
    return _precompile_build_key(command, tokens, prefix_index)


def _precompile_build_key(command: str, tokens: list[str], prefix_index: int) -> tuple[tuple[str, ...], str] | None:
    match = re.search(r"\bcargo\s+test(?=\s|$)", command)
    if match is None:
        return None
    cargo_args = tokens[prefix_index + 2 :]
    if "--no-run" in cargo_args:
        return None
    return _cargo_test_build_key(cargo_args), (
        command[: match.end()] + " --no-run" + command[match.end() :]
    )


def _tail_file(path: Path, max_lines: int = 80) -> str:
    try:
        with path.open(encoding="utf-8", errors="replace") as stream:
            lines = collections.deque(stream, maxlen=max_lines)
    except OSError as error:
        return f"(could not read precompile log: {error})"
    return "".join(lines).rstrip()


def _precompile_failure_message(path: Path, detail: str) -> str:
    return (
        f"Cargo precompile failed: {detail}; full log: {path}\n"
        f"Last 80 precompile log lines:\n{_tail_file(path)}"
    )