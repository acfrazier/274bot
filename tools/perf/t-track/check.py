#!/usr/bin/env python3
"""A10: three-run p99 gate with a measured clock-quantum allowance; no percentage allowance."""

import subprocess
import sys
from pathlib import Path

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

from check_lib.cli import main  # noqa: E402
from check_lib.collection import collect  # noqa: E402
from check_lib.constants import (  # noqa: E402
    CLASSES,
    DIAGNOSTIC_CLASSES,
    ENTRIES,
    GATING_CLASSES,
    ROUNDS,
    SAMPLES,
    SCHEMA,
)
from check_lib.gate import compare  # noqa: E402
from check_lib.stats import measure_clock_quantum, summarize  # noqa: E402


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        print(f"t-track benchmark: {error}", file=sys.stderr)
        sys.exit(1)