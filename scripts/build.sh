#!/usr/bin/env bash
# Builds breadweb with the CEF that scripts/get-cef.sh pins.
# Usage: scripts/build.sh [CARGO ARGS...]   (build --release if there are none)
set -euo pipefail
cd "$(dirname "$0")/.."
export CEF_PATH=${CEF_PATH:-$HOME/.cache/breadweb/cef}
scripts/get-cef.sh
# The vault is a program of its own, and breadweb works without it.
[ $# -gt 0 ] || set -- build --release --workspace
cargo "$@"
