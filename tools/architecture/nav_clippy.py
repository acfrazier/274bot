#!/usr/bin/env python3
"""Generate the nav action deny list from compiler-resolved Rustdoc items.

The deny list reads ``api`` with default features and ``client`` with default
features plus ``test-support``. The wider client profile includes methods that
Cargo feature unification can expose to planner production code.
The generated config marks feature- or platform-gated paths ``allow-invalid``
when the current target cannot resolve them. Checks derive the deny surface from the
compiler and compare the actual Clippy configuration; there is no source-hash
or public-item inventory baseline. Compiler probes retain the denial checks.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from nav_clippy_lib.config_gen import check_generated_files, write_generated_files
from nav_clippy_lib.probes import run_probes
from nav_clippy_lib.rustdoc import InventoryError


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--write",
        action="store_true",
        help="Generate compiler-derived clippy.toml deny lists",
    )
    mode.add_argument(
        "--check",
        action="store_true",
        help="Check Rustdoc coverage, generated config, and compiler probes",
    )
    mode.add_argument(
        "--probes-only",
        action="store_true",
        help="Run only the compiler-resolved Clippy probes",
    )
    args = parser.parse_args()
    try:
        if args.write:
            write_generated_files()
            return 0
        if args.probes_only:
            return 0 if run_probes() else 1
        deny_lists_ok = check_generated_files()
        probes_ok = run_probes()
        return 0 if deny_lists_ok and probes_ok else 1
    except (InventoryError, OSError, json.JSONDecodeError) as error:
        print(f"nav Clippy check failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())