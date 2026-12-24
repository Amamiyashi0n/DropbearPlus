#!/usr/bin/env bash
# Explicit Linux -> Windows cross-compilation wrapper; forwards to unified scripts/build.sh.
# Default target: windows (win-x64 + win-x86). Pass --target win-x64|win-x86|windows|all to override.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ $# -eq 0 ]]; then
  exec "$SCRIPT_DIR/../build.sh" --target windows
fi
has_target=0
for arg in "$@"; do
  if [[ "$arg" == "--target" || "$arg" == "-t" || "$arg" == "--architecture" || "$arg" == "-a" || "$arg" == "--test-only" || "$arg" == "-h" || "$arg" == "--help" ]]; then
    has_target=1
    break
  fi
done
if [[ "$has_target" -eq 1 ]]; then
  exec "$SCRIPT_DIR/../build.sh" "$@"
fi
exec "$SCRIPT_DIR/../build.sh" --target windows "$@"
