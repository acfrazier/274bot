"""Cell parsing, registry, live-run eligibility, and selector verification."""
from __future__ import annotations

import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
from typing import Any

from live_map_lib.constants import _CELL_NAME, ROOT
from live_map_lib.model import Cell, MapError

_SHELL_CONTROL_OPS = frozenset({"&&", "||", ";", "|", "&"})
_REDIR_WITH_NEXT_ARG = re.compile(r"^(?:\d+)?(?:>>?|<|&>>?)$")
_REDIR_ATTACHED = re.compile(r"^(?:\d+)?(?:>>?|<>?|<|&>>?|>&|<&).+$")


def _strip_shell_tail(tokens: list[str]) -> list[str]:
    cleaned: list[str] = []
    index = 0
    while index < len(tokens):
        token = tokens[index]
        if token in _SHELL_CONTROL_OPS or token.startswith(("&&", "||", ";")):
            break
        if _REDIR_WITH_NEXT_ARG.fullmatch(token):
            index += 2
            continue
        if _REDIR_ATTACHED.fullmatch(token):
            index += 1
            continue
        if token.endswith(";"):
            head = token.rstrip(";")
            if head:
                cleaned.append(head)
            break
        cleaned.append(token)
        index += 1
    return cleaned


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
        args = _strip_shell_tail(tokens[index + 2 :])
        if "--" in args:
            split = args.index("--")
            cargo_args = args[:split]
            test_args = [
                arg
                for arg in args[split + 1 :]
                if arg != "--nocapture" and not arg.startswith("--test-threads=")
            ]
            return shlex.join([*cargo_args, "--", *test_args] if test_args else cargo_args)
        return shlex.join(args)
    return ""


def _cells_by_name(config: dict[str, Any]) -> dict[str, Cell]:
    names: dict[str, Cell] = {}
    for index, row in enumerate(config["cover"]):
        for cell_spec in row["cells"]:
            cell = _cell_fields(cell_spec, f"cover row {index + 1}")
            if cell.name in names and names[cell.name] != cell:
                raise MapError(f"cell {cell.name!r} has conflicting commands or selectors")
            names[cell.name] = cell
    return names


def list_cells(config: dict[str, Any], name_filter: str | None = None) -> list[Cell]:
    cells = sorted(_cells_by_name(config).values(), key=lambda item: item.name)
    if not name_filter:
        return cells
    needle = name_filter.casefold()
    return [cell for cell in cells if needle in cell.name.casefold()]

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


# Front-end binaries whose `cargo run` is a real end-to-end run without LIVE=1:
# the harness binaries for proof flags, the operator binaries for state commands.
LIVE_BINARIES = frozenset({"panel-harness", "tui-harness", "panel-play", "tui-play"})

# Each operator binary and the harness binary that owns its proof flags.
HARNESS_OF_OPERATOR = {"panel-play": "panel-harness", "tui-play": "tui-harness"}

# Flags only the harness binaries parse; the operator binaries refuse them.
HARNESS_FLAGS = frozenset({
    "--live", "--live-file", "--smoke", "--qualify", "--qualify-hold", "--qualify-receipt",
    "--prepare-fixture", "--run-prepared", "--fixture-path", "--server-root", "--case",
    "--evidence", "--expect", "--seed-pack", "--seed-pack-grant", "--catalog-core",
    "--pair-core", "--nav-paints",
})


def _not_live_reason(cell: Cell) -> str | None:
    """Why `cell` is not a real engine-backed or shipped-binary run, else None.

    The map selects only cells that drive a real game engine (`LIVE=1`) or run
    a front-end binary. Offline, allocation, ABI, thinness, vendor and
    other headless proofs run in `xtask ci`; they never belong in this map.
    """
    if cell.name.endswith("-headless"):
        return "headless cells run in xtask ci, not in the live map"
    try:
        tokens = shlex.split(cell.command)
    except ValueError as error:
        return f"unparseable command: {error}"
    return _token_not_live_reason(tokens)


def _unsets_live(tokens: list[str]) -> bool:
    for index, token in enumerate(tokens):
        following = tokens[index + 1] if index + 1 < len(tokens) else ""
        unsets = (
            (token in ("-u", "--unset") and following.split("=", 1)[0] == "LIVE")
            or token.startswith("--unset=")
            and token.removeprefix("--unset=").split("=", 1)[0] == "LIVE"
            or token.startswith("-u")
            and not token.startswith("--")
            and token.removeprefix("-u").split("=", 1)[0] == "LIVE"
        )
        if unsets:
            return True
    return False


def _cargo_test_not_live_reason(tokens: list[str]) -> str | None:
    cargo_test = any(
        tokens[index : index + 2] == ["cargo", "test"] for index in range(len(tokens) - 1)
    )
    if not cargo_test:
        return None
    if "--list" in tokens:
        return "a cargo test cell must run its tests, not list them with --list"
    # A `harness = false` headed runner has no `--ignored`; it takes the
    # engine tree it drives as `--engine`, which an offline test never has.
    runs_ignored = "--ignored" in tokens or "--include-ignored" in tokens
    if not runs_ignored and "--engine" not in tokens:
        return (
            "a live cargo test cell must run ignored tests "
            "(--ignored or --include-ignored) or name its engine with --engine; "
            "a plain run is an offline test"
        )
    return None


def _runs_shipped_binary(tokens: list[str]) -> bool:
    return any(
        tokens[index : index + 2] == ["cargo", "run"]
        and any(
            tokens[position] == "--bin" and tokens[position + 1] in LIVE_BINARIES
            for position in range(index + 2, len(tokens) - 1)
        )
        for index in range(len(tokens) - 1)
    )


def _operator_harness_flag_reason(tokens: list[str]) -> str | None:
    for position in range(len(tokens) - 1):
        binary = tokens[position + 1]
        if tokens[position] != "--bin" or binary not in HARNESS_OF_OPERATOR:
            continue
        rest = tokens[position + 2 :]
        if "--" not in rest:
            continue
        for token in _strip_shell_tail(rest[rest.index("--") + 1 :]):
            flag = token.split("=", 1)[0]
            if flag in HARNESS_FLAGS:
                return (
                    f"{binary} takes operator flags only; run {flag} through "
                    f"--bin {HARNESS_OF_OPERATOR[binary]} with --features live-harness"
                )
    return None


def _token_not_live_reason(tokens: list[str]) -> str | None:
    if _unsets_live(tokens):
        return "the command unsets LIVE"
    operator_reason = _operator_harness_flag_reason(tokens)
    if operator_reason is not None:
        return operator_reason
    cargo_reason = _cargo_test_not_live_reason(tokens)
    if cargo_reason is not None:
        return cargo_reason
    if "LIVE=1" in tokens or _runs_shipped_binary(tokens):
        return None
    return ("the command neither sets LIVE=1 nor runs --bin panel-harness, --bin tui-harness, "
            "--bin panel-play or --bin tui-play")


def _check_isohome() -> Path | None:
    """The ISOHOME wrapper path, or None after printing the refusal."""
    isohome_value = os.environ.get("ISOHOME")
    if not isohome_value:
        print(
            "live-map: set ISOHOME in your local lab.env to the absolute isohome executable",
            file=sys.stderr,
        )
        return None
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
        return None
    return isohome


def _selector_list_command(selector_args: list[str]) -> list[str]:
    if "--" in selector_args:
        split = selector_args.index("--")
        return [
            *selector_args[:split],
            "--",
            *selector_args[split + 1 :],
            "--list",
        ]
    return [*selector_args, "--", "--list"]


def _selected_test_names(output: str) -> list[str]:
    return [
        line.split(": ", 1)[0].strip()
        for line in output.splitlines()
        if ": test" in line and line.split(": ", 1)[1].strip().startswith("test")
    ]


def _verify_one_cell(isohome: Path, cell: Cell) -> bool:
    """True when the cell's selector fails to select at least one test."""
    command = [
        str(isohome),
        "nice",
        "-n",
        "10",
        "cargo",
        "test",
        *_selector_list_command(shlex.split(cell.selector)),
    ]
    print(f"\n[{cell.name}] {shlex.join(command)}")
    result = subprocess.run(command, cwd=ROOT, check=False, capture_output=True, text=True)
    output = f"{result.stdout}{result.stderr}"
    selected = _selected_test_names(output)
    for name in selected:
        print(f"  {name}")
    print(f"  selected tests: {len(selected)}; exit: {result.returncode}")
    if result.returncode or not selected:
        print(output, file=sys.stderr, end="" if output.endswith("\n") else "\n")
        return True
    return False


def _unique_cells_for_verification(
    config: dict[str, Any], name_filter: str | None
) -> list[Cell]:
    if not name_filter:
        return sorted(_cell_registry(config).values(), key=lambda item: item.name)
    unique: dict[str, Cell] = {}
    for cell in list_cells(config, name_filter):
        previous = unique.get(cell.command)
        if previous is None or cell.name < previous.name:
            unique[cell.command] = cell
    return sorted(unique.values(), key=lambda item: item.name)


def verify_cells(config: dict[str, Any], name_filter: str | None = None) -> int:
    isohome = _check_isohome()
    if isohome is None:
        return 2
    cells = _unique_cells_for_verification(config, name_filter)
    if name_filter and not cells:
        print(f"live-map: no cells match filter {name_filter!r}", file=sys.stderr)
        return 2
    failures = 0
    print(f"Verifying test selectors for {len(cells)} unique commands")
    for cell in cells:
        if _verify_one_cell(isohome, cell):
            failures += 1
    print(f"\nSelector result: {len(cells) - failures}/{len(cells)} cells select at least one test")
    return 1 if failures else 0