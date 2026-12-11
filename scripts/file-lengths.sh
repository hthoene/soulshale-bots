#!/usr/bin/env bash
# Every Rust source file (tests included) stays at most MAX_LINES lines: a longer file is split
# along a clear seam instead of growing.
set -euo pipefail
cd "$(dirname "$0")/.."
MAX_LINES=1500
too_long=$(git ls-files -z -- '*.rs' | xargs -0 wc -l | awk -v max="$MAX_LINES" '$2 != "total" && $1 > max')
if [ -n "$too_long" ]; then
    echo "Rust files longer than $MAX_LINES lines (split them):" >&2
    echo "$too_long" >&2
    exit 1
fi
