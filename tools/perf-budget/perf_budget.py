#!/usr/bin/env python3
"""Validate versioned performance receipts without running a product."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

from perf_budget_lib.constants import (  # noqa: E402
    ALLOWED_GUARDS,
    ATTEMPT_MESSAGE,
    ATTEMPT_SOURCE,
    BUDGETS,
    CONSUMPTION_SOURCE,
    F_OBSERVATION_SCHEMA,
    GIB,
    HEADED_BUDGETS,
    HEADED_REFERENCES,
    IDLE_BUDGETS,
    MIB,
    NS,
    PRODUCT_MEMORY_BYTES,
    RANGE_PREDICATE,
    READINESS_SCHEMA,
    REFERENCE_CPUS,
    REFERENCE_ID,
    REFERENCE_PHYSICAL_BYTES,
    RESULT_SCHEMA,
    SERIES_SCHEMA,
    STARTUP_BUDGETS,
    W_OBSERVATION_SCHEMA,
    WORKING_BUDGETS,
)
from perf_budget_lib.errors import InvalidEvidence, InvalidRefresh  # noqa: E402
from perf_budget_lib.readiness import emit_readiness  # noqa: E402
from perf_budget_lib.series import aggregate_repeats, check_series  # noqa: E402
from perf_budget_lib.work_oracle import score_work_oracle  # noqa: E402
from perf_budget_lib.frames import score_frame_oracle  # noqa: E402


def _load_json(path: str | Path) -> Any:
    with Path(path).open("r", encoding="utf-8") as stream:
        return json.load(stream)


def _dump_json(value: Any, stream: Any) -> None:
    json.dump(value, stream, indent=2, sort_keys=True, allow_nan=False)
    stream.write("\n")


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    aggregate_parser = commands.add_parser("aggregate", help="combine exactly three sequential repeat receipts")
    aggregate_parser.add_argument("repeats", nargs=3, metavar="REPEAT.json")
    aggregate_parser.add_argument("--output", "-o", required=True, help="write versioned series JSON")
    check_parser = commands.add_parser("check", help="check a three-repeat series")
    check_parser.add_argument("series", metavar="SERIES.json")
    check_parser.add_argument("--mode", choices=("report-only", "gate"), default="report-only")
    readiness_parser = commands.add_parser("readiness", help="emit PT1b/PT2/PT3/PT6/PT8a/PT8b/PT9 readiness")
    readiness_parser.add_argument("evidence", metavar="READINESS.json")
    return parser


def _aggregate_command(args: argparse.Namespace) -> int:
    repeats = [_load_json(path) for path in args.repeats]
    series = aggregate_repeats(repeats)
    with Path(args.output).open("w", encoding="utf-8") as stream:
        _dump_json(series, stream)
    _dump_json(series, sys.stdout)
    return 0


def _check_command(args: argparse.Namespace) -> int:
    result = check_series(_load_json(args.series), mode=args.mode)
    _dump_json(result, sys.stdout)
    return result["exit_code"]


def _readiness_command(args: argparse.Namespace) -> int:
    readiness = emit_readiness(_load_json(args.evidence))
    _dump_json(readiness, sys.stdout)
    return 0


def _dispatch(args: argparse.Namespace) -> int:
    if args.command == "aggregate":
        return _aggregate_command(args)
    if args.command == "check":
        return _check_command(args)
    return _readiness_command(args)


def _invalid_payload(exc: Exception) -> dict[str, Any]:
    return {
        "schema": RESULT_SCHEMA,
        "status": "INVALID",
        "overall": "INVALID",
        "reasons": [str(exc)],
        "exit_code": 2,
    }


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    try:
        return _dispatch(args)
    except (OSError, json.JSONDecodeError, InvalidEvidence) as exc:
        _dump_json(_invalid_payload(exc), sys.stdout)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())