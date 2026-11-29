#!/usr/bin/env bash
set -euo pipefail
# No navigation or local game data is used by these synthetic core workloads.
export BOT_NAV_BUILD=skip
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)
cd "$repo"
exec python3 -B tools/perf/t-track/check.py "$@"
