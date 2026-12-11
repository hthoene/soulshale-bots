#!/usr/bin/env bash
# Format, file lengths, lints and tests: what CI checks.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/file-lengths.sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
